//! A small authored primitive face, with no external files or device.

use serde_json::{json, Value};

pub fn glb() -> Vec<u8> {
    let fixed = |value: Value| json!({ "animated": false, "value": value });
    let eye = |id: &str, x: f32| {
        json!({
            "name": id,
            "extensions": { "RobotData": {
                "id": id, "name": id, "type": "ellipse", "material": "basic",
                "features": {
                    "translation.x": fixed(json!(x)),
                    "translation.y": fixed(json!(0.3)),
                    "translation.z": fixed(json!(0.1)),
                    "width": fixed(json!(0.8)),
                    "height": { "animated": true, "value": {
                        "id": "eye-height", "type": "number", "default": 0.8
                    } },
                    "fillColor": fixed(json!({ "r": 0.2, "g": 0.7, "b": 1.0 }))
                }
            } }
        })
    };
    let mut json = serde_json::to_vec(&json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["RobotData"],
        "scene": 0, "scenes": [{ "nodes": [0] }],
        "nodes": [
            { "name": "face", "children": [1, 2, 3], "extensions": { "RobotData": {
                "id": "face-root", "name": "Face", "type": "group",
                "rootBounds": { "center": { "x": 0.0, "y": 0.0 }, "size": { "x": 4.0, "y": 2.5 } }
            } } },
            eye("left-eye", -0.9), eye("right-eye", 0.9),
            { "name": "mouth", "extensions": { "RobotData": {
                "id": "mouth", "name": "Mouth", "type": "rectangle", "material": "basic",
                "features": {
                    "translation.y": fixed(json!(-0.7)), "translation.z": fixed(json!(0.1)),
                    "width": fixed(json!(1.3)), "height": fixed(json!(0.12)),
                    "fillColor": fixed(json!({ "r": 0.2, "g": 0.7, "b": 1.0 }))
                }
            } } }
        ]
    }))
    .expect("example face is JSON");
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bytes = Vec::with_capacity(20 + json.len());
    bytes.extend_from_slice(b"glTF");
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&((20 + json.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"JSON");
    bytes.extend(json);
    bytes
}
