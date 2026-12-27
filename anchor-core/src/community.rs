//! Opt-in community extensions, installed from a reviewed public list.
//!
//! Nothing here touches the network until the user turns on
//! [`DesktopSettings::community_extensions`](crate::DesktopSettings). The list
//! pins one version and checksum per extension, so an author can't change what
//! people install without another review.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use crate::{ExtensionManifest, ExtensionRecord, ExtensionsHandle, SystemHandle, validate_manifest};

/// Written into folders installed from the list. Folders without it belong to
/// the user and are never replaced or removed.
pub(crate) const MARKER: &str = ".anchor-community";
/// The same, for folders installed with [`CommunityHandle::install_folder`].
const LOCAL_MARKER: &str = ".anchor-local";
/// Where problems with installing a folder are kept in [`CommunityState::errors`].
pub const FOLDER: &str = "/folder";
const MAX_LIST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PACKAGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 1000;
/// Opening the Extensions page fetches the list again if it's older than this.
const MAX_LIST_AGE: Duration = Duration::from_secs(60 * 60);
const DAMAGED: &str = "The package is damaged.";

/// Where the list and the releases come from.
#[derive(Clone, Debug)]
pub struct CommunitySource {
    pub list_url: String,
    /// Packages are at `<releases>/<repo>/releases/download/<version>/<file>`.
    pub releases_url: String,
}

impl Default for CommunitySource {
    fn default() -> Self {
        // Debug builds can try a local copy of the list and releases.
        #[cfg(debug_assertions)]
        if let Ok(url) = std::env::var("ANCHOR_COMMUNITY_SOURCE") {
            return Self {
                list_url: format!("{url}/extensions.json"),
                releases_url: url,
            };
        }
        Self {
            list_url: "https://raw.githubusercontent.com/anchor-software-org/extensions/main/extensions.json".into(),
            releases_url: "https://github.com".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CommunityPackage {
    pub sha256: String,
    pub size: u64,
}

/// One entry in the public list.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CommunityExtension {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    /// GitHub `owner/name`.
    pub repo: String,
    pub version: String,
    /// Programs the user has to install separately.
    #[serde(default)]
    pub needs: Vec<String>,
    /// Keyed by CPU (`x86_64`, `aarch64`), or `any` for scripts.
    pub packages: BTreeMap<String, CommunityPackage>,
}

impl CommunityExtension {
    fn package(&self) -> Option<(&str, &CommunityPackage)> {
        [std::env::consts::ARCH, "any"]
            .into_iter()
            .find_map(|arch| self.packages.get(arch).map(|p| (arch, p)))
    }

    /// These fields become paths and links, so be strict about them.
    fn is_valid(&self) -> bool {
        let id_ok = !self.id.is_empty()
            && self.id.split('-').all(|part| {
                !part.is_empty()
                    && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            });
        let repo_ok = self.repo.split('/').count() == 2
            && self.repo.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            });
        id_ok && repo_ok && parse_version(&self.version).is_some()
    }

    /// Whether this listing is newer than an installed version.
    pub fn updates(&self, installed: &str) -> bool {
        parse_version(&self.version) > parse_version(installed)
    }
}

fn parse_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.').map(|part| {
        let digits = !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommunityState {
    pub enabled: bool,
    pub loading: bool,
    /// Whether the list was fetched since community extensions were turned on.
    pub loaded: bool,
    pub list: Vec<CommunityExtension>,
    pub busy: BTreeSet<String>,
    /// Last problem with the list (`""`) or with one extension (its id).
    pub errors: BTreeMap<String, String>,
}

impl CommunityState {
    /// Extensions matching every word of `query`, with the best name matches first.
    pub fn search(&self, query: &str) -> Vec<&CommunityExtension> {
        let query = query.trim().to_lowercase();
        let mut found: Vec<_> = self
            .list
            .iter()
            .filter_map(|e| {
                let name = e.name.to_lowercase();
                let all = format!("{name} {} {} {}", e.id, e.author, e.description).to_lowercase();
                let rank = match name.find(&query) {
                    Some(0) => 0,
                    Some(_) => 1,
                    None => 2,
                };
                query.split_whitespace().all(|word| all.contains(word)).then_some((rank, name, e))
            })
            .collect();
        found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        found.into_iter().map(|(_, _, e)| e).collect()
    }

    /// The newer listed version of an extension that was installed from the list.
    pub fn update_for(&self, ext: &ExtensionRecord) -> Option<&CommunityExtension> {
        let version = ext.installed_version.as_deref()?;
        self.list.iter().find(|item| item.id == ext.id && item.updates(version))
    }

    /// Start clean when turned on or off. Returns whether anything changed.
    fn switch(&mut self, enabled: bool) -> bool {
        let changed = self.enabled != enabled;
        if changed {
            *self = Self {
                enabled,
                busy: std::mem::take(&mut self.busy),
                ..Default::default()
            };
        }
        changed
    }
}

/// What went wrong: a plain message for the page, and details for the logs.
#[derive(Debug)]
struct Failure {
    message: String,
    detail: String,
}

impl Failure {
    fn new(message: &str, detail: impl ToString) -> Self {
        Self { message: message.into(), detail: detail.to_string() }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { detail: message.clone(), message }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<ureq::Error> for Failure {
    fn from(err: ureq::Error) -> Self {
        let message = match err {
            ureq::Error::StatusCode(404) => "It isn't available on GitHub right now.",
            ureq::Error::StatusCode(_) => "GitHub is having problems. Try again in a few minutes.",
            ureq::Error::BodyExceedsLimit(_) => "The download is too large.",
            _ => "Can't reach GitHub. Check your internet connection.",
        };
        Self::new(message, err)
    }
}

enum Cmd {
    Refresh,
    /// Refresh if there isn't a recent list.
    Check,
    Install(String),
    InstallFolder(PathBuf),
    Remove(String),
}

#[derive(Clone)]
pub struct CommunityHandle {
    state_tx: watch::Sender<CommunityState>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    system: SystemHandle,
}

impl CommunityHandle {
    pub fn disabled(system: SystemHandle) -> Self {
        Self {
            state_tx: watch::channel(CommunityState::default()).0,
            cmd_tx: mpsc::unbounded_channel().0,
            system,
        }
    }

    pub fn spawn(
        system: SystemHandle,
        extensions: ExtensionsHandle,
        extensions_dir: PathBuf,
        source: CommunitySource,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let handle = Self {
            state_tx: watch::channel(CommunityState::default()).0,
            cmd_tx,
            system: system.clone(),
        };
        // The setting is the single source of truth for whether this is on.
        // It's loaded just after this starts, which makes the first check.
        let state_tx = handle.state_tx.clone();
        let cmd_tx = handle.cmd_tx.clone();
        let mut settings = system.watch();
        tokio::spawn(async move {
            loop {
                let enabled = settings.borrow_and_update().settings.community_extensions;
                if state_tx.send_if_modified(|s| s.switch(enabled)) && enabled {
                    let _ = cmd_tx.send(Cmd::Refresh);
                }
                if settings.changed().await.is_err() {
                    break;
                }
            }
        });
        let worker = Worker {
            extensions,
            dir: extensions_dir,
            source,
            state_tx: handle.state_tx.clone(),
            system,
            fetched: None,
        };
        tokio::spawn(worker.run(cmd_rx));
        handle
    }

    pub fn watch(&self) -> watch::Receiver<CommunityState> {
        self.state_tx.subscribe()
    }

    pub fn state(&self) -> CommunityState {
        self.state_tx.borrow().clone()
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.system.update_settings(|s| s.community_extensions = enabled);
    }

    /// Fetch the list if there isn't a recent one.
    pub fn ensure_loaded(&self) {
        let _ = self.cmd_tx.send(Cmd::Check);
    }

    pub fn refresh(&self) {
        let _ = self.cmd_tx.send(Cmd::Refresh);
    }

    pub fn install(&self, id: &str) {
        self.start(id, Cmd::Install(id.into()));
    }

    /// Install a copy of a folder on this computer. Works without the public list.
    pub fn install_folder(&self, folder: PathBuf) {
        self.start(FOLDER, Cmd::InstallFolder(folder));
    }

    pub fn remove(&self, id: &str) {
        self.start(id, Cmd::Remove(id.into()));
    }

    fn start(&self, id: &str, cmd: Cmd) {
        let mut queued = false;
        self.state_tx.send_modify(|s| {
            queued = s.busy.insert(id.into());
            s.errors.remove(id);
        });
        if queued {
            let _ = self.cmd_tx.send(cmd);
        }
    }
}

struct Worker {
    extensions: ExtensionsHandle,
    dir: PathBuf,
    source: CommunitySource,
    state_tx: watch::Sender<CommunityState>,
    system: SystemHandle,
    /// When the current list was fetched.
    fetched: Option<SystemTime>,
}

/// Uses the wall clock, so time spent asleep counts.
fn is_old(fetched: Option<SystemTime>, now: SystemTime) -> bool {
    fetched.is_none_or(|at| now.duration_since(at).map_or(true, |age| age >= MAX_LIST_AGE))
}

impl Worker {
    /// One job at a time, so installs and removals never overlap.
    async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<Cmd>) {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                Cmd::Refresh => self.refresh().await,
                Cmd::Check => {
                    let loaded = self.state_tx.borrow().loaded;
                    if !loaded || is_old(self.fetched, SystemTime::now()) {
                        self.refresh().await;
                    }
                }
                Cmd::Install(id) => {
                    let updating = self.dir.join(&id).exists();
                    let result = self.install(&id).await;
                    self.finish(&id, if updating { "update" } else { "install" }, result);
                }
                Cmd::InstallFolder(folder) => {
                    let result = self.install_folder(folder).await;
                    self.finish(FOLDER, "install", result);
                }
                Cmd::Remove(id) => {
                    let result = self.remove(&id).await;
                    self.finish(&id, "remove", result);
                }
            }
        }
    }

    fn enabled(&self) -> bool {
        self.system.state().settings.community_extensions
    }

    fn finish(&self, id: &str, action: &str, result: Result<(), Failure>) {
        self.extensions.rescan();
        if let Err(err) = &result {
            self.system.push_log(format!("extension '{id}': cannot {action}: {}", err.detail));
        }
        self.state_tx.send_modify(|s| {
            s.busy.remove(id);
            if let Err(err) = result {
                s.errors.insert(id.into(), format!("Couldn't {action} it. {}", err.message));
            }
        });
    }

    async fn refresh(&mut self) {
        if !self.enabled() {
            return;
        }
        self.state_tx.send_modify(|s| {
            s.loading = true;
            s.errors.remove("");
        });
        let url = self.source.list_url.clone();
        let result = blocking(move || parse_list(&download(&url, MAX_LIST_BYTES)?)).await;
        if let Err(err) = &result {
            self.system.push_log(format!("extensions: cannot load the list: {}", err.detail));
        }
        if result.is_ok() {
            self.fetched = Some(SystemTime::now());
        }
        let enabled = self.enabled();
        self.state_tx.send_modify(|s| {
            s.loading = false;
            // It may have been turned off while the list was downloading.
            if !enabled {
                return;
            }
            match result {
                Ok(list) => {
                    s.list = list;
                    s.loaded = true;
                }
                Err(err) => {
                    s.errors.insert(String::new(), err.message);
                }
            }
        });
    }

    async fn install(&self, id: &str) -> Result<(), Failure> {
        if !self.enabled() {
            return Err("Community extensions are off.".into());
        }
        let item = self.state_tx.borrow().list.iter().find(|e| e.id == id).cloned();
        let item = item.ok_or("It's no longer listed.")?;
        let taken = self.extensions.watch().borrow().extensions.iter().any(|e| {
            e.id == id && e.installed_version.is_none()
        });
        if taken {
            return Err("You already have your own copy.".into());
        }
        let target = self.dir.join(id);
        if !target.exists() {
            // It may have been on before it was removed by hand. New installs start off.
            self.extensions.set_enabled(id, false);
        }
        let releases = self.source.releases_url.clone();
        blocking(move || install_package(&releases, &item, &target)).await?;
        self.extensions.rescan();
        self.extensions.restart(id);
        Ok(())
    }

    async fn install_folder(&self, folder: PathBuf) -> Result<(), Failure> {
        let source = folder.clone();
        let manifest = blocking(move || read_manifest(&source)).await?;
        let id = manifest.id;
        if id.starts_with('.') || id.contains(['/', '\\']) {
            return Err(format!("Its id, '{id}', isn't valid.").into());
        }
        if manifest.exec[0].contains('/') && !folder.join(&manifest.exec[0]).is_file() {
            return Err(format!("{} is missing. Build the extension first.", manifest.exec[0]).into());
        }
        let target = self.dir.join(&id);
        let known = self.extensions.watch().borrow().extensions.iter().find(|e| e.id == id).cloned();
        let existing = known.map(|e| e.dir).or(target.exists().then(|| target.clone()));
        match existing {
            // Installing the same folder again replaces the earlier copy.
            Some(dir) if dir == target && is_installed_from_folder(&dir) => {}
            Some(dir) if is_removable(&dir) => {
                return Err(format!("{} is already installed. Remove it first.", manifest.name).into());
            }
            Some(dir) => {
                return Err(format!("{} is already in {}.", manifest.name, dir.display()).into());
            }
            None => self.extensions.set_enabled(&id, false),
        }
        blocking(move || {
            place(&target, |fresh| {
                copy_folder(&folder, fresh)?;
                fs::write(fresh.join(LOCAL_MARKER), "").map_err(cannot_save)
            })
        })
        .await?;
        self.extensions.rescan();
        self.extensions.restart(&id);
        Ok(())
    }

    async fn remove(&self, id: &str) -> Result<(), Failure> {
        let target = self.dir.join(id);
        if !is_removable(&target) {
            return Err("You added its folder yourself, so Anchor won't delete it.".into());
        }
        self.extensions.set_enabled(id, false);
        self.extensions.set_pinned(id, false);
        blocking(move || fs::remove_dir_all(&target).map_err(|e| Failure::new("Its files can't be deleted.", e))).await
    }
}

async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(job)
        .await
        .unwrap_or_else(|err| Err(Failure::new("Something went wrong in Anchor.", err)))
}

fn is_installed_from_list(dir: &Path) -> bool {
    !dir.is_symlink() && dir.join(MARKER).is_file()
}

fn is_installed_from_folder(dir: &Path) -> bool {
    !dir.is_symlink() && dir.join(LOCAL_MARKER).is_file()
}

/// Whether Anchor made this copy, so it may delete it.
pub(crate) fn is_removable(dir: &Path) -> bool {
    is_installed_from_list(dir) || is_installed_from_folder(dir)
}

/// The version of a folder installed from the list, or `None` for the user's own.
pub(crate) fn installed_version(dir: &Path) -> Option<String> {
    is_installed_from_list(dir)
        .then(|| fs::read_to_string(dir.join(MARKER)).ok())
        .flatten()
        .map(|v| v.trim().to_string())
}

fn download(url: &str, limit: u64) -> Result<Vec<u8>, Failure> {
    // Plain HTTP is only for tests against this machine.
    let local = url.starts_with("http://127.0.0.1:");
    let agent = ureq::Agent::config_builder()
        .https_only(!local)
        .tls_config(
            // Share the SDK's provider: a second one would make rustls panic.
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(anchor_sdk::crypto::default_provider())
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(60)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent("Anchor")
        .build()
        .new_agent();
    let mut response = agent.get(url).call()?;
    Ok(response.body_mut().with_config().limit(limit).read_to_vec()?)
}

fn parse_list(bytes: &[u8]) -> Result<Vec<CommunityExtension>, Failure> {
    #[derive(Deserialize)]
    struct List {
        schema: u32,
        extensions: Vec<serde_json::Value>,
    }
    let list: List =
        serde_json::from_slice(bytes)
        .map_err(|e| Failure::new("The list can't be read right now.", e))?;
    if list.schema != 1 {
        return Err("Update Anchor to see the latest extensions.".into());
    }
    // One bad entry shouldn't hide the rest.
    let mut seen = BTreeSet::new();
    Ok(list
        .extensions
        .into_iter()
        .filter_map(|v| serde_json::from_value::<CommunityExtension>(v).ok())
        .filter(|e| e.is_valid() && seen.insert(e.id.clone()))
        .collect())
}

fn install_package(
    releases: &str,
    item: &CommunityExtension,
    target: &Path,
) -> Result<(), Failure> {
    if (target.exists() || target.is_symlink()) && !is_installed_from_list(target) {
        return Err(format!("{} already exists and isn't from the list.", target.display()).into());
    }
    let (arch, package) = item.package().ok_or("There's no version for this computer's CPU.")?;
    let CommunityExtension { id, repo, version, .. } = item;
    let url = format!("{releases}/{repo}/releases/download/{version}/{id}-{arch}.tar.gz");
    let bytes = download(&url, MAX_PACKAGE_BYTES)?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if bytes.len() as u64 != package.size || !digest.eq_ignore_ascii_case(&package.sha256) {
        return Err("The download doesn't match the reviewed version.".into());
    }

    place(target, |fresh| {
        unpack(&bytes, fresh)?;
        let manifest = read_manifest(fresh).map_err(|e| Failure::new(DAMAGED, e.detail))?;
        if manifest.id != *id || manifest.version != *version {
            return Err("The package doesn't match its listing.".into());
        }
        fs::write(fresh.join(MARKER), format!("{version}\n")).map_err(cannot_save)
    })
}

fn cannot_save(err: io::Error) -> Failure {
    Failure::new("Anchor can't save its files.", err)
}

fn read_manifest(dir: &Path) -> Result<ExtensionManifest, Failure> {
    let text = fs::read_to_string(dir.join("manifest.json"))
        .map_err(|e| Failure::new("That folder has no manifest.json.", e))?;
    let invalid = |e: String| Failure::from(format!("Its manifest.json isn't valid: {e}."));
    let manifest: ExtensionManifest =
        serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    validate_manifest(&manifest).map_err(|e| invalid(e.to_string()))?;
    Ok(manifest)
}

/// Fill a new folder, then swap it in for `target`. On failure `target` is unchanged.
fn place(
    target: &Path,
    fill: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
    // Work outside the extensions folder so a half-finished copy is never loaded.
    let extensions_dir = target.parent().ok_or("Anchor can't find the extensions folder.")?;
    fs::create_dir_all(extensions_dir).map_err(cannot_save)?;
    let staging = extensions_dir.with_file_name(".extension-install");
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(cannot_save)?;
    }
    let result = (|| {
        let fresh = staging.join("new");
        fs::create_dir_all(&fresh).map_err(cannot_save)?;
        fill(&fresh)?;
        let old = staging.join("old");
        if target.exists() {
            fs::rename(target, &old).map_err(cannot_save)?;
        }
        fs::rename(&fresh, target).map_err(|err| {
            if old.exists() {
                let _ = fs::rename(&old, target);
            }
            cannot_save(err)
        })
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

/// Copy an extension's folder, leaving out hidden files and build output.
fn copy_folder(from: &Path, to: &Path) -> Result<(), Failure> {
    let cannot_read = |e: io::Error| Failure::new("Anchor can't read that folder.", e);
    let (mut files, mut bytes) = (0, 0);
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        fs::create_dir_all(to.join(&folder)).map_err(cannot_save)?;
        for entry in fs::read_dir(from.join(&folder)).map_err(cannot_read)? {
            let entry = entry.map_err(cannot_read)?;
            let name = entry.file_name();
            let shown = name.to_string_lossy();
            let build_output = folder.as_os_str().is_empty() && (shown == "target" || shown == "dist");
            if shown.starts_with('.') || shown == "__pycache__" || build_output {
                continue;
            }
            let path = folder.join(&name);
            let kind = entry.file_type().map_err(cannot_read)?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                files += 1;
                bytes += entry.metadata().map_err(cannot_read)?.len();
                if files > MAX_FILES || bytes > MAX_UNPACKED_BYTES {
                    return Err("That folder is too big to be an extension.".into());
                }
                fs::copy(entry.path(), to.join(path)).map_err(cannot_save)?;
            } else {
                return Err(format!("It contains a link ({}), which isn't supported.", path.display()).into());
            }
        }
    }
    Ok(())
}

/// Unpack a `.tar.gz`, accepting only plain files and folders inside `dest`.
fn unpack(bytes: &[u8], dest: &Path) -> Result<(), Failure> {
    let text = |e: io::Error| Failure::new(DAMAGED, e);
    let reader = flate2::read::GzDecoder::new(bytes).take(MAX_UNPACKED_BYTES);
    let mut archive = tar::Archive::new(reader);
    for (count, entry) in archive.entries().map_err(text)?.enumerate() {
        let mut entry = entry.map_err(text)?;
        if count >= MAX_FILES {
            return Err("The package has too many files.".into());
        }
        let path = entry.path().map_err(text)?.into_owned();
        if path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            return Err("The package has an unsafe path.".into());
        }
        let out = dest.join(&path);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&out).map_err(text)?;
        } else if kind.is_file() {
            fs::create_dir_all(out.parent().unwrap_or(dest)).map_err(text)?;
            let mut file = fs::File::create_new(&out).map_err(text)?;
            io::copy(&mut entry, &mut file).map_err(text)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let run = entry.header().mode().map_err(text)? & 0o111 != 0;
                let mode = if run { 0o755 } else { 0o644 };
                file.set_permissions(fs::Permissions::from_mode(mode)).map_err(text)?;
            }
        } else {
            return Err("The package has a link or special file.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    use super::*;
    use crate::EnvironmentCapabilities;

    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    struct Fixture {
        dir: tempfile::TempDir,
        files: Files,
        requests: Arc<Mutex<Vec<String>>>,
        system: SystemHandle,
        community: CommunityHandle,
    }

    /// A tiny local web server standing in for GitHub.
    fn serve() -> (String, Files, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (files, requests) = (Files::default(), Arc::new(Mutex::new(Vec::new())));
        let (served, seen) = (files.clone(), requests.clone());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let path = lines.next().unwrap().unwrap().split(' ').nth(1).unwrap().to_string();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                seen.lock().unwrap().push(path.clone());
                let body = served.lock().unwrap().get(&path).cloned();
                let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (url, files, requests)
    }

    fn package(files: &[(&str, &str)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), Default::default()));
        for (name, text) in files {
            let mut header = tar::Header::new_gnu();
            // Written directly, so tests can use names that `tar` would refuse.
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(text.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append(&header, text.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn demo(version: &str) -> Vec<u8> {
        let manifest = format!(
            r#"{{"id":"demo","name":"Demo","version":"{version}","exec":["./run.sh"]}}"#
        );
        package(&[("./manifest.json", &manifest), ("./run.sh", "#!/bin/sh\ncat")])
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (url, files, requests) = serve();
            let system = SystemHandle::new(EnvironmentCapabilities::default());
            let community = CommunityHandle::spawn(
                system.clone(),
                ExtensionsHandle::disabled(),
                dir.path().join("extensions"),
                CommunitySource { list_url: format!("{url}/list.json"), releases_url: url },
            );
            Self { dir, files, requests, system, community }
        }

        fn publish(&self, version: &str, listed: &[u8], served: Vec<u8>) {
            let sha256: String = Sha256::digest(listed).iter().map(|b| format!("{b:02x}")).collect();
            let list = serde_json::json!({"schema": 1, "extensions": [
                {"id": "../bad", "name": "", "author": "", "description": "", "repo": "a/b", "version": "1.0.0", "packages": {}},
                "nonsense",
                {"id": "demo", "name": "Demo", "author": "Me", "description": "", "repo": "me/demo", "version": version,
                 "packages": {"any": {"sha256": sha256, "size": listed.len()}}},
            ]});
            let mut files = self.files.lock().unwrap();
            files.insert("/list.json".into(), list.to_string().into_bytes());
            files.insert(format!("/me/demo/releases/download/{version}/demo-any.tar.gz"), served);
        }

        async fn until(&self, done: impl Fn(&CommunityState) -> bool) -> CommunityState {
            let mut rx = self.community.watch();
            let wait = rx.wait_for(|s| done(s));
            tokio::time::timeout(Duration::from_secs(10), wait).await.expect("timed out").unwrap().clone()
        }

        async fn load(&self) {
            self.community.set_enabled(true);
            self.community.refresh();
            self.until(|s| s.enabled && s.loaded && !s.loading).await;
        }

        async fn install(&self) -> Option<String> {
            self.community.install("demo");
            self.until(|s| s.busy.is_empty()).await.errors.get("demo").cloned()
        }

        fn target(&self) -> PathBuf {
            self.dir.path().join("extensions/demo")
        }
    }

    #[test]
    fn search_matches_every_word_and_puts_names_first() {
        let item = |id: &str, name: &str, author: &str, description: &str| CommunityExtension {
            id: id.into(),
            name: name.into(),
            author: author.into(),
            description: description.into(),
            repo: "a/b".into(),
            version: "1.0.0".into(),
            needs: vec![],
            packages: BTreeMap::new(),
        };
        let state = CommunityState {
            list: vec![
                item("battery", "Battery", "Ana", "Monitor your laptop battery."),
                item("system-monitor", "System Monitor", "Anchor", "See CPU and memory."),
                item("monitor-light", "Monitor Light", "Ben", "Change screen brightness."),
            ],
            ..Default::default()
        };
        let ids = |q: &str| state.search(q).iter().map(|e| e.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(" "), ["battery", "monitor-light", "system-monitor"]);
        assert_eq!(ids("MONITOR"), ["monitor-light", "system-monitor", "battery"]);
        assert_eq!(ids("memory anchor"), ["system-monitor"]);
        assert!(ids("memory ben").is_empty());
    }

    #[tokio::test]
    async fn nothing_is_requested_until_turned_on() {
        let f = Fixture::new();
        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.community.ensure_loaded();
        f.community.refresh();
        assert!(f.install().await.unwrap().contains("off"));
        assert!(f.requests.lock().unwrap().is_empty());

        f.load().await;
        assert_eq!(f.community.state().list.len(), 1, "bad entries are skipped");
        f.community.set_enabled(false);
        f.until(|s| !s.enabled && s.list.is_empty()).await;
        let before = f.requests.lock().unwrap().len();
        f.community.refresh();
        assert!(f.install().await.is_some());
        assert_eq!(f.requests.lock().unwrap().len(), before);
        assert!(!f.system.state().settings.community_extensions);
    }

    #[test]
    fn a_list_gets_old() {
        let now = SystemTime::now();
        let ago = |secs| Some(now - Duration::from_secs(secs));
        assert!(is_old(None, now));
        assert!(!is_old(ago(60), now));
        assert!(is_old(ago(2 * 60 * 60), now));
        // The clock was set back.
        assert!(is_old(Some(now + MAX_LIST_AGE), now));
    }

    #[tokio::test]
    async fn checks_at_startup_when_the_setting_is_on() {
        let f = Fixture::new();
        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.system.update_settings(|s| s.community_extensions = true);
        f.until(|s| s.loaded).await;
        // Opening the page soon after doesn't fetch it again.
        f.community.ensure_loaded();
        assert_eq!(f.install().await, None);
        let lists = f.requests.lock().unwrap().iter().filter(|r| *r == "/list.json").count();
        assert_eq!(lists, 1);
    }

    #[tokio::test]
    async fn installs_updates_and_removes() {
        let f = Fixture::new();
        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.load().await;
        assert_eq!(f.install().await, None);
        assert_eq!(installed_version(&f.target()).as_deref(), Some("1.0.0"));

        f.publish("1.10.0", &demo("1.10.0"), demo("1.10.0"));
        f.community.refresh();
        let state = f.until(|s| s.list.iter().any(|e| e.version == "1.10.0")).await;
        assert!(state.list[0].updates("1.9.0") && !state.list[0].updates("1.10.0"));
        assert_eq!(f.install().await, None);
        assert_eq!(installed_version(&f.target()).as_deref(), Some("1.10.0"));
        assert!(!f.dir.path().join(".extension-install").exists());

        f.community.remove("demo");
        f.until(|s| s.busy.is_empty()).await;
        assert!(!f.target().exists());
    }

    #[tokio::test]
    async fn a_failed_update_keeps_the_working_version() {
        let f = Fixture::new();
        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.load().await;
        assert_eq!(f.install().await, None);
        let wrong = demo("9.0.0");
        for (listed, served, reason) in [
            (demo("2.0.0"), demo("2.0.1"), "reviewed version"),
            (wrong.clone(), wrong, "match its listing"),
            (b"junk".to_vec(), b"junk".to_vec(), "damaged"),
            (package(&[("../escape", "x")]), package(&[("../escape", "x")]), "unsafe path"),
        ] {
            f.publish("2.0.0", &listed, served);
            f.load().await;
            let error = f.install().await.unwrap();
            assert!(error.contains(reason), "{error}");
            assert!(error.starts_with("Couldn't update it."), "{error}");
            assert_eq!(installed_version(&f.target()).as_deref(), Some("1.0.0"));
        }
        assert!(!f.dir.path().join("escape").exists());
    }

    #[tokio::test]
    async fn your_own_extensions_are_never_touched() {
        let f = Fixture::new();
        fs::create_dir_all(f.target()).unwrap();
        fs::write(f.target().join("mine"), "keep").unwrap();
        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.load().await;
        assert!(f.install().await.is_some());
        f.community.remove("demo");
        assert!(f.until(|s| s.busy.is_empty()).await.errors.contains_key("demo"));
        assert_eq!(fs::read_to_string(f.target().join("mine")).unwrap(), "keep");
    }

    #[tokio::test]
    async fn list_problems_are_explained_and_keep_the_last_list() {
        let f = Fixture::new();
        f.community.set_enabled(true);
        let state = f.until(|s| s.errors.contains_key("")).await;
        assert_eq!(state.errors[""], "It isn't available on GitHub right now.");
        assert!(!state.loaded, "opening the page tries again");

        f.publish("1.0.0", &demo("1.0.0"), demo("1.0.0"));
        f.community.ensure_loaded();
        assert!(f.until(|s| s.loaded).await.errors.is_empty());

        f.files.lock().unwrap().insert("/list.json".into(), b"<html>".to_vec());
        f.community.refresh();
        let state = f.until(|s| s.errors.contains_key("")).await;
        assert_eq!(state.errors[""], "The list can't be read right now.");
        assert_eq!(state.list.len(), 1);

        let offline = download("http://127.0.0.1:1/", 1).unwrap_err();
        assert_eq!(offline.message, "Can't reach GitHub. Check your internet connection.");
    }

    #[tokio::test]
    async fn installs_a_folder_without_the_public_list() {
        let f = Fixture::new();
        let source = f.dir.path().join("source");
        let install = async || {
            f.community.install_folder(source.clone());
            f.until(|s| s.busy.is_empty()).await.errors.get(FOLDER).cloned()
        };
        fs::create_dir_all(source.join("target")).unwrap();
        fs::write(source.join("target/big"), "x").unwrap();
        assert!(install().await.unwrap().contains("no manifest.json"));

        let manifest = r#"{"id":"demo","name":"Demo","exec":["./run.sh"]}"#;
        fs::write(source.join("manifest.json"), manifest).unwrap();
        assert!(install().await.unwrap().contains("Build the extension first"));

        fs::write(source.join("run.sh"), "one").unwrap();
        assert_eq!(install().await, None);
        fs::write(source.join("run.sh"), "two").unwrap();
        assert_eq!(install().await, None);
        assert_eq!(fs::read_to_string(f.target().join("run.sh")).unwrap(), "two");
        assert!(!f.target().join("target").exists());
        assert!(f.requests.lock().unwrap().is_empty());

        f.community.remove("demo");
        f.until(|s| s.busy.is_empty()).await;
        assert!(!f.target().exists() && source.join("run.sh").exists());

        // A folder the user put there is left alone.
        fs::create_dir_all(f.target()).unwrap();
        assert!(install().await.unwrap().contains("already in"));
    }
}
