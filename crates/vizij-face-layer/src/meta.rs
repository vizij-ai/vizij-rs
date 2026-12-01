//! RobotData normalization for render-only loading.

use arora_visuals::meta::{glb_json_chunk, AssetMeta};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct InitialTransform {
    pub(super) translation: Option<[f32; 3]>,
    pub(super) rotation: Option<[f32; 3]>,
    pub(super) scale: Option<[f32; 3]>,
}

type ReadMetadata = (
    AssetMeta,
    HashMap<String, InitialTransform>,
    HashMap<String, String>,
);

/// A feature-only GLB can leave transforms out of glTF altogether. Read the
/// same static/default features the authoring renderer uses, while preserving
/// explicit glTF transforms (and matrices) on mesh-backed exports.
pub(super) fn read_metadata(glb: &[u8]) -> anyhow::Result<ReadMetadata> {
    use serde_json::Value as Json;
    let mut json = glb_json_chunk(glb)?;
    let mut initial = HashMap::new();
    let mut names = HashMap::new();
    if let Some(nodes) = json.get_mut("nodes").and_then(Json::as_array_mut) {
        for (index, node) in nodes.iter_mut().enumerate() {
            let node_name = node
                .get("name")
                .and_then(Json::as_str)
                .map_or_else(|| format!("GltfNode{index}"), str::to_string);
            let matrix = node.get("matrix").is_some();
            let translation = node.get("translation").is_some();
            let rotation = node.get("rotation").is_some();
            let scale = node.get("scale").is_some();
            let Some(features) = node
                .get_mut("extensions")
                .and_then(|extensions| extensions.get_mut("RobotData"))
                .and_then(|data| data.get_mut("features"))
                .and_then(Json::as_object_mut)
            else {
                continue;
            };

            let transform = InitialTransform {
                translation: (!matrix && !translation)
                    .then(|| feature_triple(features, "translation", ["x", "y", "z"], 0.0))
                    .flatten(),
                rotation: (!matrix && !rotation)
                    .then(|| feature_triple(features, "rotation", ["r", "p", "y"], 0.0))
                    .flatten(),
                scale: (!matrix && !scale)
                    .then(|| feature_triple(features, "scale", ["x", "y", "z"], 1.0))
                    .flatten(),
            };
            initial.insert(node_name, transform);
            for (feature_name, feature) in features {
                if feature.get("animated").and_then(Json::as_bool) != Some(true) {
                    continue;
                }
                let Some(value) = feature.get_mut("value") else {
                    continue;
                };
                let Some(id) = value.get("id").and_then(Json::as_str).map(str::to_string) else {
                    continue;
                };
                if let Some(name) = value.get("name").and_then(Json::as_str) {
                    names.insert(id.clone(), name.to_string());
                }
                // A per-axis feature can reference one whole compound value,
                // or its already split scalar component. AssetMeta's component
                // ids join the former back into one whole-feature binding.
                let Some((_, axis)) = feature_name.rsplit_once('.') else {
                    continue;
                };
                let component = value
                    .get("default")
                    .and_then(|rest| rest.get(axis))
                    .and_then(Json::as_f64);
                if let Some(component) = component {
                    value["id"] = Json::String(format!("{id}.{axis}"));
                    value["type"] = Json::String("number".into());
                    value["default"] = Json::from(component);
                }
            }
        }
    }
    let meta = AssetMeta::from_gltf_json(&json)?;
    if meta.elements.is_empty() {
        anyhow::bail!("the GLB has no RobotData elements");
    }
    Ok((meta, initial, names))
}

fn feature_triple(
    features: &serde_json::Map<String, serde_json::Value>,
    feature: &str,
    axes: [&str; 3],
    fallback: f32,
) -> Option<[f32; 3]> {
    let stated = |feature: &serde_json::Value| {
        let value = feature.get("value")?;
        if feature.get("animated").and_then(serde_json::Value::as_bool) == Some(true) {
            value.get("default").cloned()
        } else {
            Some(value.clone())
        }
    };
    let whole = features.get(feature).and_then(stated);
    let mut any = whole.is_some();
    let mut triple = [fallback; 3];
    for (component, axis) in triple.iter_mut().zip(axes) {
        let split = features.get(&format!("{feature}.{axis}")).and_then(stated);
        any |= split.is_some();
        let whole = whole
            .as_ref()
            .and_then(|whole| whole.get(axis).or_else(|| whole.as_f64().map(|_| whole)));
        if let Some(value) = split.as_ref().or(whole).and_then(serde_json::Value::as_f64) {
            let value = value as f32;
            if value.is_finite() {
                *component = value;
            }
        }
    }
    any.then_some(triple)
}
