//! Values landing on face transforms, morphs and ambient-only materials.

use super::{FaceConfig, FaceValue};
use arora_visuals::binding::SceneBinding;
use arora_visuals::euler::EulerWrites;
use arora_visuals::instance::EntityInstance;
use arora_visuals::meta::FeatureKind;
use bevy::mesh::morph::MorphWeights;
use bevy::prelude::*;

#[derive(Component, Clone)]
struct Surface {
    base: [f32; 3],
    opacity: f32,
    metalness: f32,
    emissive: [f32; 3],
    intensity: f32,
    ambient: f32,
    shading: Shading,
}

#[derive(Clone, Copy, PartialEq)]
enum Shading {
    Standard,
    Diffuse,
    Basic,
}

pub(super) fn style_material(
    world: &mut World,
    mesh: Entity,
    kind: Option<&str>,
    config: &FaceConfig,
) {
    let Some(handle) = world
        .get::<MeshMaterial3d<StandardMaterial>>(mesh)
        .map(|handle| handle.0.clone())
    else {
        return;
    };
    let Some(mut material) = world
        .resource::<Assets<StandardMaterial>>()
        .get(&handle)
        .cloned()
    else {
        return;
    };
    let base = material.base_color.to_linear();
    let shading = match kind {
        Some("basic") => Shading::Basic,
        Some("phong" | "lambert") => Shading::Diffuse,
        _ if material.unlit => Shading::Basic,
        _ => Shading::Standard,
    };
    let surface = Surface {
        base: [base.red, base.green, base.blue],
        opacity: base.alpha,
        metalness: material.metallic,
        emissive: [
            material.emissive.red,
            material.emissive.green,
            material.emissive.blue,
        ],
        intensity: 1.0,
        ambient: config.ambient,
        shading,
    };
    material.unlit = true;
    material.double_sided = true;
    material.cull_mode = None;
    material.emissive = LinearRgba::BLACK;
    let handle = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(material);
    world
        .entity_mut(mesh)
        .insert((MeshMaterial3d(handle), surface));
    compose_material(world, mesh);
}

fn compose_material(world: &mut World, mesh: Entity) {
    let Some(surface) = world.get::<Surface>(mesh).cloned() else {
        return;
    };
    let Some(handle) = world
        .get::<MeshMaterial3d<StandardMaterial>>(mesh)
        .map(|handle| handle.0.clone())
    else {
        return;
    };
    let mut rgb = surface.base;
    if surface.shading != Shading::Basic {
        let factor = surface.ambient / std::f32::consts::PI;
        let diffuse = if surface.shading == Shading::Standard {
            (1.0 - surface.metalness) * factor
        } else {
            factor
        };
        for (i, channel) in rgb.iter_mut().enumerate() {
            *channel = surface.base[i] * diffuse + surface.emissive[i] * surface.intensity;
        }
    }
    let base_color = Color::linear_rgba(rgb[0], rgb[1], rgb[2], surface.opacity);
    let alpha_mode = if surface.opacity < 1.0 {
        AlphaMode::Blend
    } else {
        AlphaMode::Opaque
    };
    if world
        .resource::<Assets<StandardMaterial>>()
        .get(&handle)
        .is_some_and(|material| {
            material.base_color == base_color && material.alpha_mode == alpha_mode
        })
    {
        return;
    }
    if let Some(mut material) = world
        .resource_mut::<Assets<StandardMaterial>>()
        .get_mut(&handle)
    {
        material.base_color = base_color;
        material.alpha_mode = alpha_mode;
    }
}

pub(super) fn apply_value(
    world: &mut World,
    root: Entity,
    eulers: &mut EulerWrites,
    target: &str,
    feature: Option<&str>,
    value: FaceValue,
) {
    let instance = world.get::<EntityInstance>(root).unwrap();
    let bindings = if let Some(bindings) = instance.bindings.by_id.get(target) {
        bindings.clone()
    } else if let Some(element) = instance.bindings.elements.get(target) {
        let Some(feature) = feature else {
            return;
        };
        let metadata = instance
            .meta
            .elements
            .iter()
            .find(|element| element.id == target)
            .unwrap();
        let primitive_alias = metadata.primitive.is_some();
        let parsed = match (primitive_alias, feature) {
            (true, "width") => Some((FeatureKind::Scale, Some(0))),
            (true, "height") => Some((FeatureKind::Scale, Some(1))),
            (true, "fillColor") => Some((FeatureKind::Color, None)),
            (true, "fillColor.r") => Some((FeatureKind::Color, Some(0))),
            (true, "fillColor.g") => Some((FeatureKind::Color, Some(1))),
            (true, "fillColor.b") => Some((FeatureKind::Color, Some(2))),
            (true, "fillOpacity") => Some((FeatureKind::Opacity, None)),
            _ => FeatureKind::parse(feature, &metadata.morph_targets),
        };
        let Some((feature, axis)) = parsed else {
            log::warn!("face {}: no feature {feature:?} on {target}", instance.id);
            return;
        };
        let (entities, morph_index) = match &feature {
            FeatureKind::Translation | FeatureKind::Rotation | FeatureKind::Scale => {
                (vec![element.node], None)
            }
            FeatureKind::Morph(name) => (
                element.morph.into_iter().collect(),
                metadata
                    .morph_targets
                    .iter()
                    .position(|target| target == name),
            ),
            _ => {
                let own_meshes: Vec<_> = std::iter::once(element.node)
                    .chain(
                        world
                            .get::<Children>(element.node)
                            .into_iter()
                            .flat_map(|children| children.iter()),
                    )
                    .filter(|entity| world.get::<Surface>(*entity).is_some())
                    .collect();
                (
                    if own_meshes.is_empty() {
                        element.mesh.into_iter().collect()
                    } else {
                        own_meshes
                    },
                    None,
                )
            }
        };
        entities
            .into_iter()
            .map(|entity| SceneBinding {
                entity,
                feature: feature.clone(),
                axis,
                morph_index,
            })
            .collect()
    } else {
        log::warn!("face {}: no animatable or element {target}", instance.id);
        return;
    };
    for bound in bindings {
        land_value(world, eulers, &bound, value);
    }
}

fn land_value(world: &mut World, eulers: &mut EulerWrites, bound: &SceneBinding, value: FaceValue) {
    use FaceValue::{Scalar, Triple};
    let triple = |current: [f32; 3]| match (bound.axis, value) {
        (Some(axis), Scalar(value)) => {
            let mut next = current;
            next[axis] = value;
            next
        }
        (Some(axis), Triple(value)) => {
            let mut next = current;
            next[axis] = value[axis];
            next
        }
        (None, Triple(value)) => value,
        (None, Scalar(value)) => [value; 3],
    };
    match &bound.feature {
        FeatureKind::Translation | FeatureKind::Scale | FeatureKind::Rotation => {
            if !matches!(value, Triple(_))
                && bound.axis.is_none()
                && bound.feature != FeatureKind::Scale
            {
                return;
            }
            if let Some(mut transform) = world.get_mut::<Transform>(bound.entity) {
                match bound.feature {
                    FeatureKind::Translation => {
                        transform.translation =
                            Vec3::from_array(triple(transform.translation.to_array()))
                    }
                    FeatureKind::Scale => {
                        transform.scale = Vec3::from_array(triple(transform.scale.to_array()))
                    }
                    _ => match (bound.axis, value) {
                        (Some(axis), Scalar(value)) => {
                            eulers.write_axis(bound.entity, &mut transform.rotation, axis, value)
                        }
                        (Some(axis), Triple(value)) => eulers.write_axis(
                            bound.entity,
                            &mut transform.rotation,
                            axis,
                            value[axis],
                        ),
                        (None, Triple(value)) => {
                            eulers.write(bound.entity, &mut transform.rotation, value)
                        }
                        _ => {}
                    },
                }
            }
        }
        FeatureKind::Morph(_) => {
            if let (Scalar(value), Some(index)) = (value, bound.morph_index) {
                if let Some(mut weights) = world.get_mut::<MorphWeights>(bound.entity) {
                    if let Some(weight) = weights.weights_mut().get_mut(index) {
                        *weight = value;
                    }
                }
            }
        }
        feature => {
            let Some(mut surface) = world.get_mut::<Surface>(bound.entity) else {
                return;
            };
            match (feature, value) {
                (FeatureKind::Color, Triple(_) | Scalar(_))
                    if bound.axis.is_some() || matches!(value, Triple(_)) =>
                {
                    surface.base = triple(surface.base)
                }
                (FeatureKind::Emissive, Triple(_) | Scalar(_))
                    if bound.axis.is_some() || matches!(value, Triple(_)) =>
                {
                    surface.emissive = triple(surface.emissive)
                }
                (FeatureKind::Opacity, Scalar(value)) => surface.opacity = value,
                (FeatureKind::Metalness, Scalar(value)) => surface.metalness = value,
                (FeatureKind::EmissiveIntensity, Scalar(value)) => surface.intensity = value,
                // No direct light: these do not alter ambient-only shading.
                (FeatureKind::Roughness | FeatureKind::Shininess | FeatureKind::Specular, _) => {
                    return
                }
                _ => return,
            }
            compose_material(world, bound.entity);
        }
    }
}

pub(super) fn set_ambient(world: &mut World, mesh: Entity, ambient: f32) {
    if let Some(mut surface) = world.get_mut::<Surface>(mesh) {
        surface.ambient = ambient;
    }
    compose_material(world, mesh);
}

/// The unlit material's authored value, before ambient composition, or the
/// node's actual transform. Component holds must keep what the face shows,
/// including changes made by another writer such as a transform control.
pub(super) fn read_value(
    world: &World,
    eulers: &EulerWrites,
    bound: &SceneBinding,
) -> Option<FaceValue> {
    let transform = || world.get::<Transform>(bound.entity);
    let surface = || world.get::<Surface>(bound.entity);
    Some(match &bound.feature {
        FeatureKind::Translation => FaceValue::Triple(transform()?.translation.to_array()),
        FeatureKind::Rotation => {
            FaceValue::Triple(eulers.angles(bound.entity, transform()?.rotation))
        }
        FeatureKind::Scale => FaceValue::Triple(transform()?.scale.to_array()),
        FeatureKind::Color => FaceValue::Triple(surface()?.base),
        FeatureKind::Emissive => FaceValue::Triple(surface()?.emissive),
        FeatureKind::Opacity => FaceValue::Scalar(surface()?.opacity),
        FeatureKind::Metalness => FaceValue::Scalar(surface()?.metalness),
        FeatureKind::EmissiveIntensity => FaceValue::Scalar(surface()?.intensity),
        FeatureKind::Morph(_) => FaceValue::Scalar(
            *world
                .get::<MorphWeights>(bound.entity)?
                .weights()
                .get(bound.morph_index?)?,
        ),
        FeatureKind::Roughness | FeatureKind::Shininess | FeatureKind::Specular => return None,
    })
}
