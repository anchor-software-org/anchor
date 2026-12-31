use std::process::ExitCode;

use clap::Parser;
use gpui::{
    AppContext, Bounds, Entity, QuitMode, TitlebarOptions, WindowBounds, WindowHandle,
    WindowOptions, px, size,
};

use anchor::{
    control::{self, Cli},
    host::{self, Host, HostOptions, Instance},
    platform::{AppCommand, single_instance, tray},
    ui::{AnchorApp, fonts},
};

const APP_ID: &str = "io.anchor.desktop";

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(request) = cli.request {
        return control::client::run(&single_instance::default_socket_path(), request, cli.json);
    }

    // Checked before anything else, as only one Anchor can use UDP port 5027.
    let Some(instance) = Instance::claim() else {
        return ExitCode::SUCCESS;
    };

    let (gpui_app, startup_fonts) = fonts::application();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build Tokio runtime");
    let rt_handle = rt.handle().clone();

    let config_dir = host::default_config_dir();
    anchor::ui::theme::init_from_config_dir(&config_dir);
    let options = HostOptions {
        config_dir,
        has_window: true,
    };
    let host = Host::start(instance, options, rt_handle.clone());
    let core = host.core.clone();

    // Share themes with connected devices, and add theirs.
    {
        let (initial_themes, _) = anchor::ui::theme::synced_catalog_snapshot();
        core.themes
            .set_local_catalog(initial_themes, String::new());
        let themes_handle = core.themes.clone();
        let sys_handle = core.system.clone();
        rt.spawn(async move {
            let mut rx = themes_handle.watch();
            let mut last_rev = rx.borrow().received_revision;
            while rx.changed().await.is_ok() {
                let state = rx.borrow().clone();
                if state.received_revision != last_rev {
                    last_rev = state.received_revision;
                    let mut merged_total = 0usize;
                    let mut requested_active: Option<String> = None;
                    for catalog in state.remote_by_peer.values() {
                        merged_total += anchor::ui::theme::merge_remote_catalog(&catalog.themes);
                        if !catalog.active_theme_id.is_empty() {
                            requested_active = Some(catalog.active_theme_id.clone());
                        }
                    }
                    let mut applied_remote = false;
                    if let Some(ref target_id) = requested_active
                        && target_id != &anchor::ui::theme::active_theme_id()
                        && anchor::ui::theme::apply_theme(target_id).is_ok()
                    {
                        applied_remote = true;
                        sys_handle.push_log(format!(
                            "applied synced theme '{target_id}' from connected device"
                        ));
                    }
                    if merged_total > 0 || applied_remote {
                        if merged_total > 0 {
                            sys_handle.push_log(format!(
                                "synced {merged_total} theme(s) from connected device"
                            ));
                        }
                        let (entries, _) = anchor::ui::theme::synced_catalog_snapshot();
                        themes_handle.set_local_catalog(entries, String::new());
                    }
                }
            }
        });
    }

    let Host {
        command_tx,
        mut commands,
        window_control,
        instance,
        ..
    } = host;

    // Spawn native Linux Wayland StatusNotifierItem system tray icon.
    let (tray_ready_tx, mut tray_ready_rx) = tokio::sync::oneshot::channel();
    {
        let tray_tx = command_tx.clone();
        rt.spawn(async move {
            let handle = tray::spawn_tray(tray_tx).await;
            let _ = tray_ready_tx.send(handle);
        });
    }

    // Hiding closes the window, which frees its GPU memory. The app behind it
    // stays, so the page and everything typed are there when it's shown again.
    let ui_core = core.clone();
    gpui_app
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(anchor::ui::icons::AnchorAssets)
        .run(move |cx| {
            startup_fonts.load(cx);
            let app = cx.new(|cx| AnchorApp::new(ui_core, rt_handle, cx));
            cx.spawn(async move |cx| {
                let mut window = open_main_window(app.clone(), cx).await;
                assert!(window.is_some(), "Anchor needs a window to start");
                while let Some(cmd) = commands.recv().await {
                    let open = window.filter(|w| w.update(cx, |_, _, _| ()).is_ok());
                    window = match (cmd, open) {
                        (AppCommand::Quit, _) => {
                            cx.update(|cx| cx.quit());
                            break;
                        }
                        (AppCommand::Show, Some(open)) => {
                            window_control.focus(APP_ID);
                            let _ = open.update(cx, |_, window, _| window.activate_window());
                            Some(open)
                        }
                        (AppCommand::Show | AppCommand::ToggleVisibility, None) => {
                            open_main_window(app.clone(), cx).await
                        }
                        (AppCommand::Hide | AppCommand::ToggleVisibility, open) => {
                            if let Some(open) = open {
                                let _ = open.update(cx, |_, window, _| window.remove_window());
                            }
                            None
                        }
                    };
                }
            })
            .detach();
        });

    // Tell connected devices, then tear down the tray and the single-instance socket.
    rt.block_on(async move {
        host::shutdown(&core).await;
        if let Ok(handle) = tray_ready_rx.try_recv() {
            handle.shutdown().await;
        }
    });
    drop(instance);
    ExitCode::SUCCESS
}

async fn open_main_window(
    app: Entity<AnchorApp>,
    cx: &mut gpui::AsyncApp,
) -> Option<WindowHandle<AnchorApp>> {
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(980.0), px(660.0)), cx));
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_decorations: Some(gpui::WindowDecorations::Server),
            titlebar: Some(TitlebarOptions {
                title: Some("Anchor".into()),
                ..Default::default()
            }),
            app_id: Some(APP_ID.to_string()),
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title("Anchor");
            if let Some(focused) = app.read(cx).focused().cloned() {
                window.focus(&focused, cx);
            }
            app
        },
    )
    .await
    .inspect_err(|err| eprintln!("[anchor] could not open the window: {err}"))
    .ok()
}
