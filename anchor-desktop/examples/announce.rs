//! Announces an Anchor that can't do it itself, such as one in a virtual machine:
//!
//!     announce ADDRESS PORT < reply.json
//!
//! `reply.json` is that Anchor's answer to a USB probe, which has everything a device needs to know.

use std::{collections::HashMap, error::Error, io, thread};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde_json::Value;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (address, port) = (args.next().ok_or("give an address")?, args.next().ok_or("give a port")?);
    let reply: Value = serde_json::from_reader(io::stdin())?;
    let text = |name: &str| reply[name].as_str().ok_or(format!("the reply has no {name}"));

    let (id, name) = (text("node_id")?, text("device_name")?);
    let mut records = HashMap::from([
        ("node_id".into(), id.into()),
        ("device_id".into(), id.into()),
        ("device_name".into(), name.into()),
        ("name".into(), name.into()),
        ("proto".into(), "2".into()),
    ]);
    for (i, chunk) in text("certificate")?.as_bytes().chunks(200).enumerate() {
        records.insert(format!("certificate{i}"), String::from_utf8_lossy(chunk).into_owned());
    }
    let instance = format!("anchor-{}", id.get(..12).ok_or("the node_id is too short")?);
    let host = format!("{instance}.local.");
    let info = ServiceInfo::new("_anchor._udp.local.", &instance, &host, address.as_str(), port.parse()?, records)?;
    let daemon = ServiceDaemon::new()?;
    daemon.register(info)?;
    loop {
        thread::park();
    }
}
