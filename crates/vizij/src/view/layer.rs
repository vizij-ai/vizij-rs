//! The device view's commands to the render-only face layer.
//!
//! A render id belongs to one load, rather than to the device's public face
//! id: an old scene can keep drawing while its replacement becomes ready.

use arora_visuals::value::Decoded;
use bevy::prelude::*;
use vizij_face_layer::{FaceCommand, FaceConfig, FaceValue};

/// The layer identity of one load. The device's id stays on its view entity.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub(super) struct LayerFace {
    id: String,
}

impl LayerFace {
    pub(super) fn new(serial: u64) -> Self {
        Self {
            id: format!("device-view-{serial}"),
        }
    }

    pub(super) fn load(&self, glb: Vec<u8>) -> FaceCommand {
        FaceCommand::Load {
            face: self.id.clone(),
            glb,
        }
    }

    pub(super) fn unload(&self) -> FaceCommand {
        FaceCommand::Unload {
            face: self.id.clone(),
        }
    }

    pub(super) fn config(&self, config: FaceConfig) -> FaceCommand {
        FaceCommand::SetConfig {
            face: self.id.clone(),
            config,
        }
    }

    /// Queue a value already decoded and resolved against the device's holds.
    /// Its target is an animatable id, so the layer resolves its own bindings.
    pub(super) fn value(&self, target: &str, value: Decoded) -> FaceCommand {
        FaceCommand::SetValue {
            face: self.id.clone(),
            target: target.to_owned(),
            feature: None,
            value: match value {
                Decoded::Scalar(value) => FaceValue::Scalar(value),
                Decoded::Triple(value) => FaceValue::Triple(value),
            },
        }
    }
}

use super::{
    contended, decode, hold, Answer, ControlCommands, Controls, Face, FaceEvent, FaceViews,
    FeatureKind, Holds, LoadReport, PendingStatics, PoseState, SceneBinding, SceneFeatures,
    Shading, Slots, Surface, ViewOptions,
};
use arora_visuals::instance::{EntityInstance, InstanceSystems, Superseded, ViewOf};
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::message::MessageCursor;
use std::collections::{HashMap, HashSet};
use vizij_face_layer::{FaceEvent as LayerEvent, FaceLayerPlugin, FaceLayerSystems};

#[derive(Resource, Default)]
struct PendingLoads(HashMap<String, Entity>);

pub(super) fn register(app: &mut App) {
    if !app.is_plugin_added::<FaceLayerPlugin>() {
        app.add_plugins(FaceLayerPlugin { first_layer: 2 });
    }
    app.init_resource::<PendingLoads>();
}

pub(super) fn install(app: &mut App) {
    app.add_systems(PreUpdate, remember_loaded_materials)
        .add_systems(
            Update,
            (queue_statics, queue_poses)
                .chain()
                .in_set(InstanceSystems::Intake)
                .after(super::apply_view_events)
                .before(FaceLayerSystems),
        )
        .add_systems(
            Update,
            finish_loads
                .in_set(InstanceSystems::Index)
                .after(FaceLayerSystems)
                .before(super::index_faces),
        )
        .add_systems(
            Update,
            compose_surfaces
                .in_set(InstanceSystems::Apply)
                .after(super::tone_faces)
                .after(super::apply_poses),
        );
}

/// Load into a separate render identity so replacing the device's face does
/// not retire the previous visible scene before its replacement is drawn.
pub(super) fn load(
    commands: &mut Commands,
    root: Entity,
    serial: u64,
    glb: Vec<u8>,
    options: &ViewOptions,
) {
    let mut layer = LayerFace::new(serial);
    let config = FaceConfig {
        ambient: if options.unlit {
            std::f32::consts::PI
        } else {
            options.ambient
        },
        ..Default::default()
    };
    commands.queue(move |world: &mut World| {
        // The view can share an app with another host. Its private render id
        // must not borrow that host's instance when the indexed root is joined.
        let occupied: HashSet<_> = world
            .query::<(Entity, &EntityInstance)>()
            .iter(world)
            .filter(|(entity, _)| *entity != root)
            .map(|(_, instance)| instance.id.clone())
            .collect();
        let base = layer.id.clone();
        let mut suffix = 0u64;
        while occupied.contains(&layer.id)
            || world.resource::<PendingLoads>().0.contains_key(&layer.id)
        {
            suffix += 1;
            layer.id = format!("{base}-{suffix}");
        }
        world.entity_mut(root).insert(layer.clone());
        world
            .resource_mut::<PendingLoads>()
            .0
            .insert(layer.id.clone(), root);
        world.write_message(layer.load(glb));
        world.write_message(layer.config(config));
    });
}

/// The layer releases an adopted scene and its camera together at intake.
/// The device releases pending presentation cameras and compatibility roots.
/// Only a compatibility root owns bytes in FaceAssets; its relative path can
/// equal a path in the layer's separate memory source.
pub(super) fn retire(
    commands: &mut Commands,
    root: Entity,
    camera: Entity,
    assets: &super::FaceAssets,
    asset_path: &str,
) {
    let assets = assets.clone();
    let asset_path = asset_path.to_owned();
    commands.queue(move |world: &mut World| {
        if let Some(layer) = world.get::<LayerFace>(root).cloned() {
            let pending = world
                .resource_mut::<PendingLoads>()
                .0
                .remove(&layer.id)
                .is_some();
            world.write_message(layer.unload());
            if pending {
                world.despawn(root);
                world.despawn(camera);
            } else if let Ok(mut entity) = world.get_entity_mut(root) {
                // The layer consumes Unload at its next intake. Until then,
                // its instance, visibility and camera must stay consistent.
                entity.remove::<Face>();
            }
        } else {
            assets.remove(&asset_path);
            world.despawn(root);
            world.despawn(camera);
        }
    });
}

fn descendants(world: &World, root: Entity) -> Vec<Entity> {
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        found.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    found
}

/// Keep the loader's original material inputs before the layer composes its
/// albedo. Device tone mapping and held material values need those inputs.
fn remember_loaded_materials(world: &mut World) {
    let pending: Vec<_> = world
        .resource::<PendingLoads>()
        .0
        .iter()
        .map(|(id, outer)| (id.clone(), *outer))
        .collect();
    for (id, outer) in pending {
        let Some((public_id, factor)) = world.get::<EntityInstance>(outer).map(|instance| {
            (
                instance.id.clone(),
                world.resource::<ViewOptions>().albedo_factor(),
            )
        }) else {
            continue;
        };
        let tone = world
            .resource::<FaceViews>()
            .0
            .get(&public_id)
            .map(|view| view.tone_mapping)
            .unwrap_or_default();
        let render = world
            .query_filtered::<(Entity, &EntityInstance), Without<Face>>()
            .iter(world)
            .find(|(_, instance)| instance.id == id && !instance.bindings.indexed)
            .map(|(entity, _)| entity);
        let Some(render) = render else { continue };
        let kinds: HashMap<_, _> = world
            .get::<EntityInstance>(render)
            .unwrap()
            .meta
            .elements
            .iter()
            .map(|element| (element.node_name.clone(), element.material.clone()))
            .collect();
        for mesh in descendants(world, render) {
            if world.get::<Mesh3d>(mesh).is_none() || world.get::<Surface>(mesh).is_some() {
                continue;
            }
            let Some(handle) = world
                .get::<MeshMaterial3d<StandardMaterial>>(mesh)
                .map(|material| material.0.clone())
            else {
                continue;
            };
            let Some(material) = world
                .resource::<Assets<StandardMaterial>>()
                .get(&handle)
                .cloned()
            else {
                continue;
            };
            let mut at = Some(mesh);
            let mut declared = None;
            while let Some(entity) = at {
                if let Some(kind) = world
                    .get::<Name>(entity)
                    .and_then(|name| kinds.get(name.as_str()))
                {
                    declared = Some(kind.clone());
                    break;
                }
                at = world.get::<ChildOf>(entity).map(ChildOf::parent);
            }
            let shading = match declared {
                Some(kind) => Shading::of(kind.as_deref()),
                None if material.unlit => Shading::Basic,
                None => Shading::Standard,
            };
            world
                .entity_mut(mesh)
                .insert(Surface::from_material(&material, factor, shading, tone));
        }
    }
}

fn fail_load(world: &mut World, outer: Entity, error: String) {
    let Some((face_id, camera, slot)) = world
        .get::<EntityInstance>(outer)
        .zip(world.get::<Face>(outer))
        .map(|(instance, face)| (instance.id.clone(), instance.camera, face.slot))
    else {
        return;
    };
    world.resource_mut::<Slots>().release(slot);
    world.despawn(camera);
    world.despawn(outer);
    world.write_message(FaceEvent::LoadFailed {
        face_id: face_id.clone(),
        error,
    });
    let previous = world
        .query_filtered::<(Entity, &EntityInstance, &LoadReport), (With<Face>, With<Superseded>)>()
        .iter(world)
        .filter(|(_, instance, _)| instance.id == face_id)
        .max_by_key(|(_, _, report)| report.serial)
        .map(|(entity, _, _)| entity);
    if let Some(previous) = previous {
        world.entity_mut(previous).remove::<Superseded>();
    } else {
        world.resource_scope(|world, mut commands: Mut<ControlCommands>| {
            commands.forget_view(&face_id, world.resource::<Controls>());
        });
    }
}

fn finish_loads(world: &mut World, mut events: Local<MessageCursor<LayerEvent>>) {
    let failures: Vec<_> = events
        .read(world.resource::<Messages<LayerEvent>>())
        .filter_map(|event| match event {
            LayerEvent::LoadFailed { face, error } => Some((face.clone(), error.clone())),
            LayerEvent::Loaded { .. } => None,
        })
        .collect();
    for (id, error) in failures {
        let outer = world.resource_mut::<PendingLoads>().0.remove(&id);
        if let Some(outer) = outer {
            fail_load(world, outer, error);
        }
    }

    let pending: Vec<_> = world
        .resource::<PendingLoads>()
        .0
        .iter()
        .map(|(id, outer)| (id.clone(), *outer))
        .collect();
    for (id, outer) in pending {
        let render = world
            .query_filtered::<(Entity, &EntityInstance), Without<Face>>()
            .iter(world)
            .find(|(_, instance)| instance.id == id && instance.bindings.indexed)
            .map(|(entity, _)| entity);
        let Some(render) = render else { continue };
        // The device supplies its own metadata. Its declared node targets
        // must exist in the finished scene before the load is accepted.
        let missing: Vec<_> = {
            let Some(instance) = world.get::<EntityInstance>(outer) else {
                continue;
            };
            let names: HashSet<_> = descendants(world, render)
                .into_iter()
                .filter_map(|entity| world.get::<Name>(entity))
                .map(Name::as_str)
                .collect();
            instance
                .meta
                .elements
                .iter()
                .map(|element| element.node_name.as_str())
                .filter(|name| !names.contains(*name))
                .map(str::to_owned)
                .collect()
        };
        if !missing.is_empty() {
            world.write_message(LayerFace { id: id.clone() }.unload());
            world.resource_mut::<PendingLoads>().0.remove(&id);
            fail_load(
                world,
                outer,
                format!(
                    "its scene has no node {} that its RobotData names",
                    missing.join(", ")
                ),
            );
            continue;
        }
        let Some(old) = world.entity_mut(outer).take::<EntityInstance>() else {
            continue;
        };
        let Some(mut face) = world.entity_mut(outer).take::<Face>() else {
            continue;
        };
        let Some(mut report) = world.entity_mut(outer).take::<LoadReport>() else {
            continue;
        };
        let superseded = world.get::<Superseded>(outer).is_some();
        let camera = old.camera;
        let layer_camera = world.get::<EntityInstance>(render).unwrap().camera;
        let layers = world
            .get::<RenderLayers>(render)
            .cloned()
            .unwrap_or_default();
        let tone = world
            .resource::<FaceViews>()
            .0
            .get(&old.id)
            .map(|view| view.tone_mapping)
            .unwrap_or_default();
        let factor = world.resource::<ViewOptions>().albedo_factor();

        let primitives: Vec<_> = {
            let instance = world.get::<EntityInstance>(render).unwrap();
            instance
                .meta
                .elements
                .iter()
                .filter_map(|element| {
                    Some((
                        instance.bindings.elements.get(&element.id)?.mesh?,
                        element.primitive?,
                        Shading::of(element.material.as_deref()),
                    ))
                })
                .collect()
        };
        for (mesh, primitive, shading) in primitives {
            if world.get::<Surface>(mesh).is_some() {
                continue;
            }
            let [r, g, b] = primitive.fill;
            let material = StandardMaterial {
                base_color: Color::linear_rgba(r, g, b, primitive.opacity),
                ..Default::default()
            };
            world
                .entity_mut(mesh)
                .insert(Surface::from_material(&material, factor, shading, tone));
        }
        let surfaces = descendants(world, render)
            .into_iter()
            .filter(|entity| world.get::<Surface>(*entity).is_some())
            .collect();
        {
            let instance = world.get::<EntityInstance>(render).unwrap();
            face.pose = PoseState {
                contended: contended(&instance.bindings.by_id),
                surfaces,
                ..Default::default()
            };
        }
        {
            let mut instance = world.get_mut::<EntityInstance>(render).unwrap();
            instance.id = old.id.clone();
            instance.camera = camera;
            instance.draw_order = old.draw_order;
            instance.ready = false;
        }
        let elements = world
            .get::<EntityInstance>(render)
            .unwrap()
            .meta
            .elements
            .iter()
            .map(|element| (element.id.clone(), element.name.clone()))
            .collect();
        let slot = face.slot;
        report.answer = Answer::Loaded;
        world.entity_mut(render).insert((
            face,
            report,
            LayerFace { id: id.clone() },
            Transform::from_translation(super::slot_origin(slot)),
            Visibility::Inherited,
        ));
        if superseded {
            world.entity_mut(render).insert(Superseded);
        }
        world
            .entity_mut(camera)
            .insert((layers, ViewOf(render), arora_visuals::drawn::Warming));
        world.despawn(layer_camera);
        world.despawn(outer);
        world.resource_mut::<PendingLoads>().0.remove(&id);
        world.write_message(FaceEvent::Loaded {
            face_id: old.id,
            elements,
        });
    }
}

/// The device's own surface keeps raw material values for holds and tone;
/// the layer applies the corresponding drawing command to its material.
fn remember_surface(scene: &mut SceneFeatures, bound: &SceneBinding, value: Decoded) {
    let Ok((_, mut surface)) = scene.surfaces.get_mut(bound.entity) else {
        return;
    };
    let mut value = value;
    if let (Some(axis), Decoded::Scalar(component)) = (bound.axis, value) {
        let mut triple = match bound.feature {
            FeatureKind::Color => surface.base,
            FeatureKind::Emissive => surface.emissive,
            _ => return,
        };
        let Some(at) = triple.get_mut(axis) else {
            return;
        };
        *at = component;
        value = Decoded::Triple(triple);
    }
    match (&bound.feature, value) {
        (FeatureKind::Color, Decoded::Triple(value)) => surface.base = value,
        (FeatureKind::Emissive, Decoded::Triple(value)) => surface.emissive = value,
        (FeatureKind::Opacity, Decoded::Scalar(value)) => surface.opacity = value,
        (FeatureKind::Metalness, Decoded::Scalar(value)) => surface.metalness = value,
        (FeatureKind::EmissiveIntensity, Decoded::Scalar(value)) => {
            surface.emissive_intensity = value
        }
        _ => {}
    }
}

fn queue_poses(
    mut faces: Query<(&EntityInstance, &LayerFace, &mut Face)>,
    holds: Res<Holds>,
    mut scene: SceneFeatures,
    mut commands: MessageWriter<FaceCommand>,
) {
    for (instance, layer, mut face) in &mut faces {
        if !instance.bindings.indexed {
            continue;
        }
        let face = &mut *face;
        let held = holds.of(&instance.id);
        let pose = &mut face.pose;
        let reland = std::mem::take(&mut pose.reland);
        face.rig.visit_pose(|id, value| {
            let Some(bounds) = instance.bindings.by_id.get(id) else {
                return;
            };
            let Some(bound) = bounds.first() else { return };
            let Some(mut decoded) = decode(&bound.feature, bound.axis, value) else {
                return;
            };
            if let Some(held) = held {
                let shown = || {
                    pose.shown.get(id).copied().or_else(|| {
                        scene.read(
                            &pose.eulers,
                            bound.entity,
                            &bound.feature,
                            bound.morph_index,
                        )
                    })
                };
                match hold::resolve(held, id, decoded, shown) {
                    Some(kept) => decoded = kept,
                    None => return,
                }
            }
            if !reland && pose.shown.get(id) == Some(&decoded) && !pose.contended.contains(id) {
                return;
            }
            for bound in bounds {
                remember_surface(&mut scene, bound, decoded);
            }
            commands.write(layer.value(id, decoded));
            pose.shown.insert(id.to_owned(), decoded);
        });
    }
}

fn queue_statics(
    mut pending: ResMut<PendingStatics>,
    mut faces: Query<(&EntityInstance, &LayerFace, &mut Face), Without<Superseded>>,
    mut scene: SceneFeatures,
    mut commands: MessageWriter<FaceCommand>,
) {
    for (instance, layer, mut face) in &mut faces {
        if !instance.bindings.indexed {
            continue;
        }
        let Some(edits) = pending.0.remove(&instance.id) else {
            continue;
        };
        for (element_id, feature, value) in edits {
            let target = instance
                .meta
                .elements
                .iter()
                .find(|element| element.id == element_id)
                .zip(instance.bindings.elements.get(&element_id));
            let Some((element, targets)) = target else {
                log::warn!("face {}: no element {element_id}", instance.id);
                continue;
            };
            let Some((kind, axis)) = FeatureKind::parse(&feature, &element.morph_targets) else {
                log::warn!(
                    "face {}: {element_id} has no feature {feature:?}",
                    instance.id
                );
                continue;
            };
            let (entity, morph_index) = match &kind {
                FeatureKind::Translation | FeatureKind::Rotation | FeatureKind::Scale => {
                    (Some(targets.node), None)
                }
                FeatureKind::Morph(target) => (
                    targets.morph,
                    element.morph_targets.iter().position(|m| m == target),
                ),
                _ => (targets.mesh, None),
            };
            let (Some(entity), Some(decoded)) = (entity, decode(&kind, axis, &value)) else {
                log::warn!(
                    "face {}: {feature} of {element_id} does not take {value:?}",
                    instance.id
                );
                continue;
            };
            remember_surface(
                &mut scene,
                &SceneBinding {
                    entity,
                    feature: kind,
                    axis,
                    morph_index,
                },
                decoded,
            );
            let mut command = layer.value(&element_id, decoded);
            if let FaceCommand::SetValue {
                feature: output, ..
            } = &mut command
            {
                *output = Some(feature);
            }
            commands.write(command);
            face.pose.reland = true;
        }
    }
}

/// Device tone is composed after layer writes, never from already-toned
/// pixels. Unchanged output leaves the material asset untouched.
fn compose_surfaces(
    faces: Query<&Face, With<LayerFace>>,
    surfaces: Query<(&MeshMaterial3d<StandardMaterial>, &Surface)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for face in &faces {
        for mesh in &face.pose.surfaces {
            let Ok((handle, surface)) = surfaces.get(*mesh) else {
                continue;
            };
            let Some(material) = materials.get(&handle.0) else {
                continue;
            };
            let wanted = surface.color();
            let alpha = if surface.opacity < 1.0 {
                AlphaMode::Blend
            } else {
                AlphaMode::Opaque
            };
            if material.base_color != wanted || material.alpha_mode != alpha {
                if let Some(mut material) = materials.get_mut(&handle.0) {
                    surface.apply(&mut material);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arora_visuals::binding::SceneBindings;
    use arora_visuals::meta::AssetMeta;
    use bevy::camera::RenderTarget;
    use bevy::ecs::system::RunSystemOnce;

    fn app() -> App {
        let mut app = App::new();
        register(&mut app);
        app.init_resource::<FaceViews>()
            .insert_resource(Slots(vec![0, 1]))
            .insert_resource(ViewOptions {
                background: Color::BLACK,
                fit: super::super::Fit::Contain,
                zoom: Vec2::ONE,
                ambient: std::f32::consts::FRAC_PI_2,
                unlit: false,
            })
            .add_message::<FaceEvent>();
        app
    }

    fn device(world: &mut World, slot: usize, ready: bool) -> Entity {
        let camera = world
            .spawn((Camera3d::default(), Camera::default(), Msaa::Sample4))
            .id();
        world
            .spawn((
                EntityInstance {
                    id: "device-face".into(),
                    asset_path: String::new(),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings::default(),
                    camera,
                    draw_order: super::super::drawing_order(slot),
                    ready,
                },
                Face {
                    bundle: Default::default(),
                    rig: vizij_arora_hal::RigHal::new(),
                    slot,
                    pose: PoseState::default(),
                },
                LoadReport {
                    serial: slot as u64,
                    answer: if ready {
                        Answer::Loaded
                    } else {
                        Answer::Pending
                    },
                },
            ))
            .id()
    }

    #[test]
    fn an_indexed_layer_keeps_the_device_camera_and_public_load_identity() {
        let mut app = app();
        let world = app.world_mut();
        let outer = device(world, 1, false);
        let camera = world.get::<EntityInstance>(outer).unwrap().camera;
        let target = Handle::<Image>::default();
        world
            .entity_mut(camera)
            .insert(RenderTarget::Image(target.clone().into()));
        let layer = LayerFace::new(1);
        world.entity_mut(outer).insert(layer.clone());
        world
            .resource_mut::<PendingLoads>()
            .0
            .insert(layer.id.clone(), outer);
        let layer_camera = world.spawn_empty().id();
        let render = world
            .spawn((
                EntityInstance {
                    id: layer.id,
                    asset_path: "face.glb".into(),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings {
                        indexed: true,
                        ..Default::default()
                    },
                    camera: layer_camera,
                    draw_order: -1,
                    ready: false,
                },
                RenderLayers::none().with(2),
                Transform::default(),
            ))
            .id();

        world
            .run_system_once(finish_loads)
            .expect("adopt the indexed layer");
        assert!(!world.entities().contains(outer));
        assert!(!world.entities().contains(layer_camera));
        let instance = world.get::<EntityInstance>(render).unwrap();
        assert_eq!(instance.id, "device-face");
        assert_eq!(instance.camera, camera);
        assert_eq!(instance.asset_path, "face.glb");
        assert!(!instance.ready, "the device still waits for a drawn frame");
        assert_eq!(world.get::<Face>(render).unwrap().slot, 1);
        assert_eq!(world.get::<Msaa>(camera), Some(&Msaa::Sample4));
        assert!(world.get::<arora_visuals::drawn::Warming>(camera).is_some());
        let Some(RenderTarget::Image(actual)) = world.get::<RenderTarget>(camera) else {
            panic!("the device image target remains");
        };
        assert_eq!(actual.handle, target);
        assert!(world.resource::<PendingLoads>().0.is_empty());
        assert_eq!(world.resource::<Messages<FaceEvent>>().len(), 1);
        world.run_system_once(finish_loads).expect("an idle pass");
        assert_eq!(world.resource::<Messages<FaceEvent>>().len(), 1);
    }

    #[test]
    fn a_failed_layer_load_keeps_the_previous_ready_device_face() {
        let mut app = app();
        let world = app.world_mut();
        let previous = device(world, 0, true);
        world.entity_mut(previous).insert(Superseded);
        let previous_camera = world.get::<EntityInstance>(previous).unwrap().camera;
        let outer = device(world, 1, false);
        let camera = world.get::<EntityInstance>(outer).unwrap().camera;
        let layer = LayerFace::new(1);
        world.entity_mut(outer).insert(layer.clone());
        world
            .resource_mut::<PendingLoads>()
            .0
            .insert(layer.id.clone(), outer);
        world.write_message(LayerEvent::LoadFailed {
            face: layer.id,
            error: "invalid scene".into(),
        });

        world
            .run_system_once(finish_loads)
            .expect("answer the failed load");
        assert!(!world.entities().contains(outer));
        assert!(!world.entities().contains(camera));
        assert!(world.entities().contains(previous_camera));
        assert!(world.get::<EntityInstance>(previous).unwrap().ready);
        assert!(world.get::<Superseded>(previous).is_none());
        assert_eq!(world.resource::<Slots>().0, [0]);
        let mut cursor = MessageCursor::<FaceEvent>::default();
        let events: Vec<_> = cursor
            .read(world.resource::<Messages<FaceEvent>>())
            .cloned()
            .collect();
        assert_eq!(
            events,
            [FaceEvent::LoadFailed {
                face_id: "device-face".into(),
                error: "invalid scene".into(),
            }]
        );
    }

    /// Exercise the real asset loader and both command intakes without a
    /// render device: the device pose must reach the layer's bound node.
    fn glb_from_json(json: &serde_json::Value) -> Vec<u8> {
        let mut json = serde_json::to_vec(json).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut glb = Vec::new();
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&((20 + json.len()) as u32).to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json);
        glb
    }

    #[test]
    fn a_device_pose_reaches_a_loaded_layer_through_its_commands() {
        use super::super::{
            Compositions, ControlSize, FaceAssets, HeldModifiers, Placements, Selections,
            ViewEvent, ViewEvents,
        };
        use arora_hal::Hal;
        use arora_types::data::StateChange;
        use arora_visuals::control::Modifiers;
        use arora_visuals::transform_gizmo::GizmoDrags;
        use bevy::asset::AssetMetaCheck;
        use serde_json::json;
        use vizij_api_core::Value;

        let json = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["RobotData"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{
                "name": "dot",
                "extensions": { "RobotData": {
                    "id": "dot-element", "name": "Dot", "type": "ellipse",
                    "material": "basic",
                    "rootBounds": { "center": { "x": 0.0, "y": 0.0 }, "size": { "x": 4.0, "y": 2.0 } },
                    "features": {
                        "translation.x": { "animated": true, "value": {
                            "id": "motion", "type": "number", "default": 0.0
                        }},
                        "width": { "animated": false, "value": 1.0 },
                        "height": { "animated": false, "value": 1.0 },
                        "fillColor": { "animated": false, "value": { "r": 1.0, "g": 0.0, "b": 0.0 } }
                    }
                }}
            }]
        });
        let meta = super::super::meta::FaceMeta {
            asset: AssetMeta::from_gltf_json(&json).expect("synthetic RobotData"),
            bundle: Default::default(),
        };
        let cancelled_meta = super::super::meta::FaceMeta {
            asset: AssetMeta::from_gltf_json(&json).expect("synthetic cancellation metadata"),
            bundle: Default::default(),
        };
        let glb = glb_from_json(&json);
        let plain_json = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": "plain" }]
        });
        let plain_meta = super::super::meta::FaceMeta {
            asset: AssetMeta::from_gltf_json(&plain_json).expect("synthetic plain glTF"),
            bundle: Default::default(),
        };
        let plain_glb = glb_from_json(&plain_json);

        let rig = vizij_arora_hal::RigHal::new();
        rig.try_send(&StateChange::set("motion", Value::F64(1.25)));
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut app = App::new();
        FaceAssets::register(&mut app);
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                meta_check: AssetMetaCheck::Never,
                ..Default::default()
            },
            bevy::transform::TransformPlugin,
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::world_serialization::WorldSerializationPlugin,
            bevy::scene::ScenePlugin,
            bevy::gltf::GltfPlugin::default(),
        ))
        .init_asset::<StandardMaterial>()
        .init_resource::<Slots>()
        .init_resource::<Placements>()
        .init_resource::<FaceViews>()
        .init_resource::<PendingStatics>()
        .init_resource::<Selections>()
        .init_resource::<Holds>()
        .init_resource::<Compositions>()
        .init_resource::<ControlCommands>()
        .init_resource::<Controls>()
        .init_resource::<HeldModifiers>()
        .init_resource::<GizmoDrags>()
        .init_resource::<Modifiers>()
        .insert_resource(ViewOptions {
            background: Color::BLACK,
            fit: super::super::Fit::Contain,
            zoom: Vec2::ONE,
            ambient: std::f32::consts::FRAC_PI_2,
            unlit: false,
        })
        .insert_resource(ViewEvents(std::sync::Mutex::new(receiver)))
        .add_message::<FaceEvent>()
        .add_systems(
            Update,
            (
                super::super::answering_systems(),
                super::super::index_faces.in_set(InstanceSystems::Index),
                (
                    super::super::apply_statics,
                    super::super::tone_faces,
                    super::super::apply_poses,
                )
                    .chain()
                    .in_set(InstanceSystems::Apply),
            ),
        );
        install(&mut app);
        app.add_observer(super::super::mark_spawned);
        app.finish();
        app.cleanup();
        let foreign_camera = app.world_mut().spawn_empty().id();
        let foreign = app
            .world_mut()
            .spawn(EntityInstance {
                id: "device-view-0".into(),
                asset_path: "host-owned.glb".into(),
                meta: AssetMeta::default(),
                bindings: SceneBindings {
                    indexed: true,
                    ..Default::default()
                },
                camera: foreign_camera,
                draw_order: 0,
                ready: true,
            })
            .id();
        sender
            .send(ViewEvent::LoadFace {
                face_id: "device-face".into(),
                meta: Box::new(meta),
                glb: glb.clone(),
                rig: rig.clone(),
            })
            .unwrap();
        for _ in 0..1000 {
            app.update();
            let world = app.world_mut();
            let root = world
                .query_filtered::<(Entity, &EntityInstance), (With<Face>, With<LayerFace>)>()
                .iter(world)
                .find(|(_, instance)| instance.id == "device-face" && instance.bindings.indexed)
                .map(|(entity, _)| entity);
            if let Some(root) = root {
                let instance = world.get::<EntityInstance>(root).unwrap();
                let node = instance.bindings.elements["dot-element"].node;
                if world.get::<Transform>(node).unwrap().translation.x == 1.25 {
                    assert!(world.get::<LayerFace>(root).is_some());
                    assert!(world.get::<ControlSize>(instance.camera).is_some());
                    let kept = world.get::<EntityInstance>(foreign).unwrap();
                    assert_eq!(kept.id, "device-view-0");
                    assert_eq!(kept.asset_path, "host-owned.glb");
                    assert_eq!(kept.camera, foreign_camera);
                    assert!(world.get::<Face>(foreign).is_none());

                    // Cancelling before the same intake can adopt a scene
                    // has no legacy memory path to remove.
                    let mut replies = MessageCursor::<FaceEvent>::default();
                    sender
                        .send(ViewEvent::LoadFace {
                            face_id: "discarded".into(),
                            meta: Box::new(cancelled_meta),
                            glb,
                            rig,
                        })
                        .unwrap();
                    sender
                        .send(ViewEvent::UnloadFace {
                            face_id: "discarded".into(),
                        })
                        .unwrap();
                    app.update();
                    let failed: Vec<_> = replies
                        .read(app.world().resource::<Messages<FaceEvent>>())
                        .filter_map(|event| match event {
                            FaceEvent::LoadFailed { face_id, error } if face_id == "discarded" => {
                                Some(error.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(failed, [super::super::UNLOADED.to_owned()]);
                    app.update();
                    let world = app.world_mut();
                    assert_eq!(world.get::<EntityInstance>(root).unwrap().id, "device-face");
                    assert_eq!(
                        world.get::<EntityInstance>(foreign).unwrap().asset_path,
                        "host-owned.glb"
                    );
                    assert!(world
                        .query_filtered::<&EntityInstance, With<Face>>()
                        .iter(world)
                        .all(|instance| instance.id != "discarded"));

                    // The first layer path and the first compatibility path
                    // can be equal, but each memory source owns its own bytes.
                    let layer_path = world
                        .get::<EntityInstance>(root)
                        .unwrap()
                        .asset_path
                        .clone();
                    let camera = world.get::<EntityInstance>(root).unwrap().camera;
                    assert_eq!(layer_path, "face-0.glb");
                    let mut compatibility_replies = MessageCursor::<FaceEvent>::default();
                    let mut compatibility_loaded = 0;
                    sender
                        .send(ViewEvent::LoadFace {
                            face_id: "face".into(),
                            meta: Box::new(plain_meta),
                            glb: plain_glb.clone(),
                            rig: vizij_arora_hal::RigHal::new(),
                        })
                        .unwrap();
                    sender
                        .send(ViewEvent::UnloadFace {
                            face_id: "device-face".into(),
                        })
                        .unwrap();
                    app.update();
                    let world = app.world_mut();
                    assert!(world.get::<EntityInstance>(root).is_none());
                    assert!(world.get_entity(camera).is_err());
                    let kept = world
                        .resource::<FaceAssets>()
                        .dir
                        .get_asset(std::path::Path::new(&layer_path))
                        .expect("unloading the layer must keep the compatibility bytes");
                    assert_eq!(kept.value(), plain_glb);
                    for _ in 0..1000 {
                        app.update();
                        let world = app.world_mut();
                        for event in
                            compatibility_replies.read(world.resource::<Messages<FaceEvent>>())
                        {
                            match event {
                                FaceEvent::Loaded { face_id, .. } if face_id == "face" => {
                                    compatibility_loaded += 1;
                                }
                                FaceEvent::LoadFailed { face_id, error } if face_id == "face" => {
                                    panic!("the compatibility face failed to load: {error}");
                                }
                                _ => {}
                            }
                        }
                        let ready = world
                            .query_filtered::<&EntityInstance, With<Face>>()
                            .iter(world)
                            .any(|instance| instance.id == "face" && instance.bindings.indexed);
                        if ready {
                            assert_eq!(compatibility_loaded, 1, "one public load answer");
                            let kept = world.get::<EntityInstance>(foreign).unwrap();
                            assert_eq!(kept.id, "device-view-0");
                            assert_eq!(kept.asset_path, "host-owned.glb");
                            assert_eq!(kept.camera, foreign_camera);
                            assert!(world.get_entity(foreign_camera).is_ok());
                            sender
                                .send(ViewEvent::UnloadFace {
                                    face_id: "face".into(),
                                })
                                .unwrap();
                            app.update();
                            assert!(app
                                .world()
                                .resource::<FaceAssets>()
                                .dir
                                .get_asset(std::path::Path::new(&layer_path))
                                .is_none());
                            let world = app.world_mut();
                            assert!(
                                compatibility_replies
                                    .read(world.resource::<Messages<FaceEvent>>())
                                    .all(|event| !matches!(
                                        event,
                                        FaceEvent::Loaded { face_id, .. }
                                            | FaceEvent::LoadFailed { face_id, .. }
                                            if face_id == "face"
                                    )),
                                "unloading a loaded face must not answer its load again"
                            );
                            let kept = world.get::<EntityInstance>(foreign).unwrap();
                            assert_eq!(kept.id, "device-view-0");
                            assert_eq!(kept.asset_path, "host-owned.glb");
                            assert_eq!(kept.camera, foreign_camera);
                            assert!(world.get_entity(foreign_camera).is_ok());
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    panic!("the compatibility face did not finish loading");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the real device pose did not reach its loaded layer");
    }
}
