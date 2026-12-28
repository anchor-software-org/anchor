//! Typed records and validation helpers for `org.anchor.ui@1`.

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};
use prost::Message;

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.ui";
pub const CAPABILITY_MAJOR: u32 = 1;

pub const CATALOG_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.ui.ExtensionCatalog";
pub const TREE_UPDATE_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.ui.UiTreeUpdate";
pub const EVENT_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.ui.UiEvent";
pub const CONTROL_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.ui.ExtensionControl";

pub const MAX_UI_TREE_DEPTH: usize = 16;
pub const MAX_UI_TREE_NODES: usize = 500;
pub const MAX_UI_TREE_BYTES: usize = 256 * 1024;
pub const MAX_ICON_PNG_BYTES: usize = 64 * 1024;

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            CATALOG_TYPE_URL.into(),
            TREE_UPDATE_TYPE_URL.into(),
            EVENT_TYPE_URL.into(),
            CONTROL_TYPE_URL.into(),
        ],
        supports_datagrams: false,
    }
}

pub fn endpoint_advertisement() -> EndpointAdvertisement {
    EndpointAdvertisement {
        endpoint_id: ENDPOINT_ID.into(),
        capabilities: vec![advertisement()],
    }
}

pub type UiTone = v2::capabilities::ui::UiTone;
pub type UiEmphasis = v2::capabilities::ui::UiEmphasis;
pub type ExtensionStatus = v2::capabilities::ui::ExtensionStatus;
pub type ExtensionControlAction = v2::capabilities::ui::ExtensionControlAction;
pub type UiNode = v2::capabilities::ui::UiNode;
pub type UiNodeKind = v2::capabilities::ui::ui_node::Kind;
pub type UiVStack = v2::capabilities::ui::UiVStack;
pub type UiHStack = v2::capabilities::ui::UiHStack;
pub type UiGrid = v2::capabilities::ui::UiGrid;
pub type UiCard = v2::capabilities::ui::UiCard;
pub type UiText = v2::capabilities::ui::UiText;
pub type UiBadge = v2::capabilities::ui::UiBadge;
pub type UiProgress = v2::capabilities::ui::UiProgress;
pub type UiMetric = v2::capabilities::ui::UiMetric;
pub type UiDivider = v2::capabilities::ui::UiDivider;
pub type UiButton = v2::capabilities::ui::UiButton;
pub type UiSize = v2::capabilities::ui::UiSize;
pub type UiHaptic = v2::capabilities::ui::UiHaptic;
pub type UiToggle = v2::capabilities::ui::UiToggle;
pub type UiSlider = v2::capabilities::ui::UiSlider;
pub type UiSelectOption = v2::capabilities::ui::UiSelectOption;
pub type UiSelect = v2::capabilities::ui::UiSelect;
pub type UiTextInput = v2::capabilities::ui::UiTextInput;
pub type UiTree = v2::capabilities::ui::UiTree;
pub type UiToast = v2::capabilities::ui::UiToast;
pub type ExtensionDescriptor = v2::capabilities::ui::ExtensionDescriptor;
pub type ExtensionCatalog = v2::capabilities::ui::ExtensionCatalog;
pub type UiTreeUpdate = v2::capabilities::ui::UiTreeUpdate;
pub type UiEvent = v2::capabilities::ui::UiEvent;
pub type UiEventPayload = v2::capabilities::ui::ui_event::Payload;
pub type ExtensionControl = v2::capabilities::ui::ExtensionControl;

pub fn encode_catalog(v: &ExtensionCatalog) -> Vec<u8> {
    v.encode_to_vec()
}
pub fn decode_catalog(b: &[u8]) -> Result<ExtensionCatalog, prost::DecodeError> {
    ExtensionCatalog::decode(b)
}
pub fn encode_tree_update(v: &UiTreeUpdate) -> Vec<u8> {
    v.encode_to_vec()
}
pub fn decode_tree_update(b: &[u8]) -> Result<UiTreeUpdate, prost::DecodeError> {
    UiTreeUpdate::decode(b)
}
pub fn encode_event(v: &UiEvent) -> Vec<u8> {
    v.encode_to_vec()
}
pub fn decode_event(b: &[u8]) -> Result<UiEvent, prost::DecodeError> {
    UiEvent::decode(b)
}
pub fn encode_control(v: &ExtensionControl) -> Vec<u8> {
    v.encode_to_vec()
}
pub fn decode_control(b: &[u8]) -> Result<ExtensionControl, prost::DecodeError> {
    ExtensionControl::decode(b)
}

/// Validate a [`UiTree`] against depth, node-count, and encoded-size limits so
/// a buggy or malicious extension cannot OOM or stall Desktop/Android renderers.
pub fn validate_ui_tree(tree: &UiTree) -> Result<(), String> {
    let encoded_len = tree.encoded_len();
    if encoded_len > MAX_UI_TREE_BYTES {
        return Err(format!(
            "UiTree exceeds max size ({encoded_len} > {MAX_UI_TREE_BYTES} bytes)"
        ));
    }
    let Some(root) = tree.root.as_ref() else {
        return Ok(());
    };
    let mut nodes = 0usize;
    validate_node(root, 1, &mut nodes)
}

fn validate_node(node: &UiNode, depth: usize, nodes: &mut usize) -> Result<(), String> {
    if depth > MAX_UI_TREE_DEPTH {
        return Err(format!("UiTree exceeds max depth ({MAX_UI_TREE_DEPTH})"));
    }
    *nodes += 1;
    if *nodes > MAX_UI_TREE_NODES {
        return Err(format!(
            "UiTree exceeds max node count ({MAX_UI_TREE_NODES})"
        ));
    }
    let Some(kind) = node.kind.as_ref() else {
        return Err("UiNode missing kind".into());
    };
    if let UiNodeKind::Slider(sl) = kind {
        if !sl.min.is_finite() || !sl.max.is_finite() || !sl.value.is_finite() || !sl.step.is_finite() {
            return Err(format!("slider '{}' contains non-finite bounds or value", sl.id));
        }
        if sl.min >= sl.max {
            return Err(format!(
                "slider '{}' has invalid bounds (min {} >= max {})",
                sl.id, sl.min, sl.max
            ));
        }
        if sl.step < 0.0 {
            return Err(format!("slider '{}' has negative step {}", sl.id, sl.step));
        }
    }
    let children: &[UiNode] = match kind {
        UiNodeKind::Vstack(v) => &v.children,
        UiNodeKind::Hstack(h) => &h.children,
        UiNodeKind::Grid(g) => &g.children,
        UiNodeKind::Card(c) => &c.children,
        _ => &[],
    };
    for child in children {
        validate_node(child, depth + 1, nodes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_round_trip_and_validation() {
        let tree = UiTree {
            revision: 3,
            root: Some(UiNode {
                kind: Some(UiNodeKind::Card(UiCard {
                    title: "Desk Lamp".into(),
                    subtitle: "Bluetooth LE".into(),
                    children: vec![
                        UiNode {
                            kind: Some(UiNodeKind::Toggle(UiToggle {
                                id: "power".into(),
                                label: "Power".into(),
                                checked: true,
                                disabled: false,
                            })),
                        },
                        UiNode {
                            kind: Some(UiNodeKind::Slider(UiSlider {
                                id: "brightness".into(),
                                label: "Brightness".into(),
                                min: 0.0,
                                max: 100.0,
                                step: 1.0,
                                value: 80.0,
                                unit: "%".into(),
                                disabled: false,
                                optimistic: true,
                            })),
                        },
                    ],
                })),
            }),
        };
        assert!(validate_ui_tree(&tree).is_ok());

        let update = UiTreeUpdate {
            extension_id: "com.example.blelight".into(),
            status: ExtensionStatus::Running as i32,
            error: String::new(),
            ui_tree: Some(tree),
            toast: None,
            haptic: UiHaptic::Tick as i32,
        };
        let bytes = encode_tree_update(&update);
        assert_eq!(decode_tree_update(&bytes).unwrap(), update);
    }

    #[test]
    fn rejects_excessive_tree_depth() {
        let mut node = UiNode {
            kind: Some(UiNodeKind::Divider(UiDivider {})),
        };
        for _ in 0..(MAX_UI_TREE_DEPTH + 2) {
            node = UiNode {
                kind: Some(UiNodeKind::Vstack(UiVStack {
                    gap: 4,
                    children: vec![node],
                })),
            };
        }
        let tree = UiTree {
            revision: 1,
            root: Some(node),
        };
        assert!(validate_ui_tree(&tree).is_err());
    }
}
