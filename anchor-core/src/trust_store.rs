//! Lightweight JSON persistence for trusted `anchor/2` peers on disk
//! (`~/.config/anchor/v2/trusted_peers.json`).

use std::{fs, path::Path};

use anchor_sdk::{NODE_ID_BYTES, PeerId, SHA256_BYTES, TrustedPeer};

/// Persist trusted peers as a minimal hex-encoded line format (zero extra crate deps).
/// Format per line: `<node_id_hex>|<cert_fp_hex>|<device_kind>|<server_name>|<display_name>`
pub fn load_trusted_peers(path: &Path) -> Vec<TrustedPeer> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines() {
        let parts: Vec<&str> = line.splitn(5, '|').collect();
        if parts.len() != 5 {
            continue;
        }
        let (Some(node_id), Some(fp), Ok(device_kind)) = (
            decode_fixed::<NODE_ID_BYTES>(parts[0]),
            decode_fixed::<SHA256_BYTES>(parts[1]),
            parts[2].parse::<i32>(),
        ) else {
            continue;
        };
        out.push(TrustedPeer {
            id: PeerId(node_id),
            certificate_fingerprint: fp,
            device_kind,
            server_name: parts[3].to_string(),
            display_name: parts[4].to_string(),
        });
    }
    out
}

pub fn save_trusted_peers(path: &Path, peers: &[TrustedPeer]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = String::new();
    for p in peers {
        buf.push_str(&encode_hex(&p.id.0));
        buf.push('|');
        buf.push_str(&encode_hex(&p.certificate_fingerprint));
        buf.push('|');
        buf.push_str(&p.device_kind.to_string());
        buf.push('|');
        buf.push_str(&p.server_name.replace('|', ""));
        buf.push('|');
        buf.push_str(&p.display_name.replace(['|', '\n'], " "));
        buf.push('\n');
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, buf)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_fixed<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
