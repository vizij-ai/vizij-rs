//! Faces rendered from RobotData and driven by a host's values.
//!
//! The host supplies GLB bytes, values and a render target. This layer
//! interprets no behavior graph and owns no device or frame publisher.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use arora_visuals::binding::{ElementTargets, SceneBinding, SceneBindings};
use arora_visuals::euler::EulerWrites;
use arora_visuals::instance::{EntityInstance, InstancePlugin, InstanceSystems};
use arora_visuals::meta::{FeatureKind, PrimitiveShape};
use arora_visuals::transform_gizmo::GizmoPart;
use arora_visuals::view_layer::{is_mask, ViewLayerSystems, VIEW_LAYERS_FROM};
use bevy::asset::io::memory::{Dir, MemoryAssetReader};
use bevy::asset::io::AssetSourceBuilder;
use bevy::asset::AssetApp;
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::camera::{RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::ecs::message::MessageCursor;
use bevy::gltf::GltfAssetLabel;
use bevy::mesh::morph::MorphWeights;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowRef};

mod features;
mod meta;
pub mod view;
use features::{apply_value, set_ambient, style_material};
use meta::{read_metadata, InitialTransform};
pub use view::FaceViewPlugin;

pub use arora_visuals::value::Decoded as FaceValue;

/// How the authored face bounds fit its target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// Keep every part of the face visible, with letterboxing as needed.
    #[default]
    Contain,
    /// Fill the target, cropping the excess axis.
    Cover,
    /// Scale each axis to the target independently.
    Stretch,
}

/// The appearance and framing of one face.
#[derive(Component, Clone, Debug)]
pub struct FaceConfig {
    /// The target's clear color.
    pub background: Color,
    /// How the authored bounds fit the target.
    pub fit: Fit,
    /// Magnification after fitting, independently on each axis.
    pub zoom: Vec2,
    /// Ambient light intensity; diffuse materials use this divided by pi.
    pub ambient: f32,
}

impl Default for FaceConfig {
    fn default() -> Self {
        Self {
            background: Color::BLACK,
            fit: Fit::Contain,
            zoom: Vec2::ONE,
            ambient: std::f32::consts::FRAC_PI_2,
        }
    }
}

/// A host's change to a face. Values persist until the next write.
#[derive(Message, Clone)]
pub enum FaceCommand {
    /// Load a GLB's RobotData and scene under this id.
    Load { face: String, glb: Vec<u8> },
    /// Despawn the face and release its GLB.
    Unload { face: String },
    /// Write an animatable, or an element's named feature.
    SetValue {
        face: String,
        target: String,
        feature: Option<String>,
        value: FaceValue,
    },
    /// Render into the supplied image, or draw nothing when it is absent.
    SetTarget {
        face: String,
        target: Option<Handle<Image>>,
    },
    /// Draw through this face's camera into a host-owned window.
    ///
    /// On the web, the window's `canvas` selector chooses a page canvas.
    /// Add [`FaceViewPlugin`] for shared picking, selection outlines and
    /// controls. [`SetTarget`](Self::SetTarget) selects an image again, or
    /// deactivates either route when its target is `None`.
    SetViewTarget { face: String, target: WindowRef },
    /// Set this face's framing and appearance.
    SetConfig { face: String, config: FaceConfig },
}

/// The result of loading one face.
#[derive(Message, Debug)]
pub enum FaceEvent {
    /// The scene is indexed and can receive values by animatable id.
    Loaded {
        face: String,
        animatables: Vec<(String, String)>,
    },
    /// The face could not be loaded.
    LoadFailed { face: String, error: String },
}

/// Installs the render-only face layer. The host chooses the GPU backend.
///
/// Add this plugin before `AssetPlugin` (and therefore before `DefaultPlugins`)
/// so its in-memory GLB source is registered. Face content uses layers from
/// `first_layer` through (but excluding)
/// [`VIEW_LAYERS_FROM`]; layers 0 and 1 are scene content, and layers at or
/// above that boundary belong to per-view aids and selection masks. The host
/// reserves the entire intervening pool exclusively for this plugin. Each
/// live or loading face holds one layer; unloading or a failed scene load
/// releases it, and replacing an id reuses its layer even when the pool is
/// full. An invalid start or an exhausted pool emits [`FaceEvent::LoadFailed`]
/// before allocating scene entities or storing GLB bytes.
pub struct FaceLayerPlugin {
    /// The host-selected first face layer, at least 2 and below [`VIEW_LAYERS_FROM`].
    pub first_layer: usize,
}

/// The layer's command intake and scene/value application in `Update`.
/// A host queuing commands in `Update` orders its writer before this set;
/// a host reading the resulting face state orders its reader after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct FaceLayerSystems;

impl Plugin for FaceLayerPlugin {
    fn build(&self, app: &mut App) {
        let assets = FaceAssets {
            dir: Dir::default(),
            next: 0,
        };
        let dir = assets.dir.clone();
        app.register_asset_source(
            "vizij-face",
            AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
        )
        .insert_resource(assets)
        .insert_resource(FirstLayer(self.first_layer))
        .init_resource::<Faces>()
        .add_message::<FaceCommand>()
        .add_message::<FaceEvent>()
        .add_plugins(InstancePlugin)
        .add_observer(mark_spawned)
        .add_systems(
            Update,
            take_commands
                .in_set(InstanceSystems::Intake)
                .in_set(FaceLayerSystems),
        )
        .add_systems(
            Update,
            advance_faces
                .in_set(InstanceSystems::Index)
                .in_set(FaceLayerSystems),
        )
        .add_systems(
            PostUpdate,
            layer_descendants
                .after(ViewLayerSystems)
                .before(VisibilitySystems::CheckVisibility),
        );

        // The GLB world spawner needs the types it deserializes registered
        // even when the host leaves Bevy's automatic registration disabled.
        app.register_type::<Name>()
            .register_type::<ChildOf>()
            .register_type::<Children>()
            .register_type::<Transform>()
            .register_type::<GlobalTransform>()
            .register_type::<bevy::transform::components::TransformTreeChanged>()
            .register_type::<Visibility>()
            .register_type::<InheritedVisibility>()
            .register_type::<ViewVisibility>()
            .register_type::<bevy::camera::primitives::Aabb>()
            .register_type::<Mesh3d>()
            .register_type::<MeshMaterial3d<StandardMaterial>>()
            .register_type::<MorphWeights>()
            .register_type::<bevy::mesh::morph::MeshMorphWeights>()
            .register_type::<bevy::gltf::GltfSceneName>()
            .register_type::<bevy::gltf::GltfMeshName>()
            .register_type::<bevy::gltf::GltfMaterialName>()
            .register_type::<bevy::gltf::GltfExtras>()
            .register_type::<bevy::gltf::GltfMeshExtras>()
            .register_type::<bevy::gltf::GltfMaterialExtras>();
    }
}

#[derive(Resource)]
struct FirstLayer(usize);

#[derive(Resource)]
struct FaceAssets {
    dir: Dir,
    next: u64,
}

impl FaceAssets {
    fn push(&mut self, glb: Vec<u8>) -> String {
        let path = format!("face-{}.glb", self.next);
        self.next += 1;
        self.dir.insert_asset(Path::new(&path), glb);
        path
    }
}

#[derive(Resource, Default)]
struct Faces(HashMap<String, Entity>);

#[derive(Component)]
struct FaceState {
    scene: Entity,
    pending: Vec<(String, Option<String>, FaceValue)>,
    eulers: EulerWrites,
    materials: Vec<Entity>,
    config_changed: bool,
    framed_aspect: f32,
    view_target: bool,
    view_used: bool,
    held_pending: HashMap<String, FaceValue>,
    layer: usize,
    initial: HashMap<String, InitialTransform>,
    animatable_names: HashMap<String, String>,
}

#[derive(Component)]
struct SceneSpawned;

fn mark_spawned(ready: On<bevy::world_serialization::WorldInstanceReady>, mut commands: Commands) {
    if let Ok(mut root) = commands.get_entity(ready.entity) {
        root.insert(SceneSpawned);
    }
}

fn take_commands(world: &mut World, mut cursor: Local<MessageCursor<FaceCommand>>) {
    let commands: Vec<_> = cursor
        .read(world.resource::<Messages<FaceCommand>>())
        .cloned()
        .collect();
    for command in commands {
        match command {
            FaceCommand::Load { face, glb } => load_face(world, face, glb),
            FaceCommand::Unload { face } => {
                if let Some(root) = world.resource_mut::<Faces>().0.remove(&face) {
                    if world.get::<FaceState>(root).unwrap().view_used {
                        let instance_id = world.get::<EntityInstance>(root).unwrap().id.clone();
                        view::forget_face(world, &instance_id);
                    }
                    despawn_face(world, root, Some("unloaded before its scene was indexed"));
                }
            }
            FaceCommand::SetValue {
                face,
                target,
                feature,
                value,
            } => {
                if let Some(root) = world.resource::<Faces>().0.get(&face).copied() {
                    world
                        .get_mut::<FaceState>(root)
                        .unwrap()
                        .pending
                        .push((target, feature, value));
                } else {
                    log::warn!("face {face}: value names no loaded face");
                }
            }
            FaceCommand::SetTarget { face, target } => {
                let target = match target {
                    Some(target) => RenderTarget::Image(target.into()),
                    None => RenderTarget::None { size: UVec2::ONE },
                };
                set_target(world, &face, target, false);
            }
            FaceCommand::SetViewTarget { face, target } => {
                set_target(world, &face, RenderTarget::Window(target), true);
            }
            FaceCommand::SetConfig { face, config } => {
                if let Some(root) = world.resource::<Faces>().0.get(&face).copied() {
                    if !config.zoom.is_finite()
                        || config.zoom.min_element() <= 0.0
                        || !config.ambient.is_finite()
                    {
                        log::warn!("face {face}: invalid framing or ambient light");
                        continue;
                    }
                    world.entity_mut(root).insert(config);
                    world.get_mut::<FaceState>(root).unwrap().config_changed = true;
                } else {
                    log::warn!("face {face}: config names no loaded face");
                }
            }
        }
    }
}

fn set_target(world: &mut World, face: &str, target: RenderTarget, view_target: bool) {
    let Some(root) = world.resource::<Faces>().0.get(face).copied() else {
        log::warn!("face {face}: target names no loaded face");
        return;
    };
    let instance = world.get::<EntityInstance>(root).unwrap();
    let camera = instance.camera;
    let active = !matches!(target, RenderTarget::None { .. }) && instance.bindings.indexed;
    let was_view = world.get::<FaceState>(root).unwrap().view_target;
    if view_target || was_view {
        let order = if view_target { 0 } else { -1 };
        let mut instance = world.get_mut::<EntityInstance>(root).unwrap();
        instance.draw_order = order;
        instance.ready = false;
        world.get_mut::<Camera>(camera).unwrap().order = order;
        view::target_changed(world, camera);
    }
    let mut camera_entity = world.entity_mut(camera);
    let mut placed = camera_entity.get_mut::<Camera>().unwrap();
    placed.is_active = active;
    camera_entity.insert(target);
    let mut state = world.get_mut::<FaceState>(root).unwrap();
    state.view_target = view_target;
    state.view_used |= view_target;
    state.config_changed = true;
}

/// Use the host window itself rather than a cached camera projection: a
/// resize must be fitted before Bevy computes this frame's projection.
fn target_aspect(world: &mut World, camera: Entity, view_target: bool) -> f32 {
    match world.get::<RenderTarget>(camera).cloned() {
        Some(RenderTarget::Image(target)) => world
            .resource::<Assets<Image>>()
            .get(&target.handle)
            .map(|image| image.width() as f32 / image.height().max(1) as f32),
        Some(RenderTarget::Window(target)) if view_target => {
            let window = match target {
                WindowRef::Entity(entity) => Some(entity),
                WindowRef::Primary => world
                    .query_filtered::<Entity, (With<Window>, With<PrimaryWindow>)>()
                    .iter(world)
                    .next(),
            };
            window
                .and_then(|entity| world.get::<Window>(entity))
                .map(|window| window.width().max(1.0) / window.height().max(1.0))
        }
        _ => None,
    }
    .unwrap_or(1.0)
}

fn load_face(world: &mut World, face: String, glb: Vec<u8>) {
    let (meta, initial, animatable_names) = match read_metadata(&glb) {
        Ok(meta) => meta,
        Err(error) => {
            world.write_message(FaceEvent::LoadFailed {
                face,
                error: error.to_string(),
            });
            return;
        }
    };
    let previous = world.resource::<Faces>().0.get(&face).copied();
    let first = world.resource::<FirstLayer>().0;
    let layer = (2..VIEW_LAYERS_FROM)
        .contains(&first)
        .then(|| {
            previous
                .and_then(|root| world.get::<FaceState>(root).map(|state| state.layer))
                .or_else(|| {
                    (first..VIEW_LAYERS_FROM).find(|layer| {
                        world.resource::<Faces>().0.values().all(|root| {
                            world
                                .get::<FaceState>(*root)
                                .is_none_or(|state| state.layer != *layer)
                        })
                    })
                })
        })
        .flatten();
    let Some(layer) = layer else {
        let error = if !(2..VIEW_LAYERS_FROM).contains(&first) {
            format!(
                "first_layer must be in 2..{VIEW_LAYERS_FROM}; scene and view layers are reserved"
            )
        } else {
            format!("face content layer pool {first}..{VIEW_LAYERS_FROM} is exhausted")
        };
        world.write_message(FaceEvent::LoadFailed { face, error });
        return;
    };
    if let Some(previous) = previous {
        world.resource_mut::<Faces>().0.remove(&face);
        despawn_face(
            world,
            previous,
            Some("replaced before its scene was indexed"),
        );
    }
    let path = world.resource_mut::<FaceAssets>().push(glb);
    let asset = world
        .resource::<AssetServer>()
        .load(GltfAssetLabel::Scene(0).from_asset(format!("vizij-face://{path}")));
    let config = FaceConfig::default();
    let (cx, cy, _, _) = meta.root_bounds.unwrap_or((0.0, 0.0, 5.0, 4.0));
    let camera = world
        .spawn((
            Camera3d::default(),
            Camera {
                is_active: false,
                order: -1,
                clear_color: ClearColorConfig::Custom(config.background),
                ..default()
            },
            RenderTarget::None { size: UVec2::ONE },
            Projection::Orthographic(OrthographicProjection::default_3d()),
            Transform::from_xyz(cx, cy, 100.0).looking_to(Vec3::NEG_Z, Vec3::Y),
            RenderLayers::none().with(layer),
            Tonemapping::None,
            DebandDither::Disabled,
            Msaa::Off,
            bevy::light::cluster::ClusterConfig::Single,
        ))
        .id();
    let scene = world.spawn(WorldAssetRoot(asset)).id();
    let root = world
        .spawn((
            EntityInstance {
                id: face.clone(),
                asset_path: path,
                meta,
                bindings: SceneBindings::default(),
                camera,
                draw_order: -1,
                ready: false,
            },
            FaceState {
                scene,
                pending: Vec::new(),
                eulers: EulerWrites::default(),
                materials: Vec::new(),
                config_changed: true,
                framed_aspect: 1.0,
                view_target: false,
                view_used: false,
                held_pending: HashMap::new(),
                layer,
                initial,
                animatable_names,
            },
            config,
            RenderLayers::none().with(layer),
            Transform::default(),
            Visibility::Hidden,
        ))
        .id();
    world.entity_mut(scene).insert(ChildOf(root));
    world.resource_mut::<Faces>().0.insert(face, root);
}

fn despawn_face(world: &mut World, root: Entity, reason: Option<&str>) {
    if let Some(instance) = world.get::<EntityInstance>(root) {
        let camera = instance.camera;
        let path = instance.asset_path.clone();
        if !instance.bindings.indexed {
            if let Some(reason) = reason {
                world.write_message(FaceEvent::LoadFailed {
                    face: instance.id.clone(),
                    error: reason.into(),
                });
            }
        }
        world
            .resource::<FaceAssets>()
            .dir
            .remove_asset(Path::new(&path));
        world.despawn(camera);
    }
    world.despawn(root);
}

fn advance_faces(world: &mut World) {
    let roots: Vec<_> = world
        .query_filtered::<Entity, With<FaceState>>()
        .iter(world)
        .collect();
    for root in roots {
        let indexed = world.get::<EntityInstance>(root).unwrap().bindings.indexed;
        let camera = world.get::<EntityInstance>(root).unwrap().camera;
        if world.get::<FaceState>(root).unwrap().view_target {
            let aspect = target_aspect(world, camera, true);
            let mut state = world.get_mut::<FaceState>(root).unwrap();
            if state.framed_aspect != aspect {
                state.config_changed = true;
            }
        }
        let state = world.get::<FaceState>(root).unwrap();
        if indexed
            && !state.config_changed
            && state.pending.is_empty()
            && state.held_pending.is_empty()
        {
            continue;
        }
        let mut state = world.entity_mut(root).take::<FaceState>().unwrap();
        if !indexed {
            let failure = world.get::<WorldAssetRoot>(state.scene).and_then(|asset| {
                match world.resource::<AssetServer>().load_state(&asset.0) {
                    bevy::asset::LoadState::Failed(error) => Some(error.to_string()),
                    _ => None,
                }
            });
            let result = if let Some(error) = failure {
                Err(error)
            } else if world.get::<SceneSpawned>(state.scene).is_some() {
                index_face(world, root, &mut state)
            } else {
                Ok(false)
            };
            match result {
                Err(error) => {
                    let face = world.get::<EntityInstance>(root).unwrap().id.clone();
                    world.write_message(FaceEvent::LoadFailed {
                        face: face.clone(),
                        error,
                    });
                    world.resource_mut::<Faces>().0.remove(&face);
                    if state.view_used {
                        view::forget_face(world, &face);
                    }
                    despawn_face(world, root, None);
                    continue;
                }
                Ok(false) => {
                    world.entity_mut(root).insert(state);
                    continue;
                }
                Ok(true) => {}
            }
        }
        if state.config_changed {
            configure_face(world, root, &mut state);
            state.config_changed = false;
        }
        let mut writes: Vec<_> = state
            .held_pending
            .drain()
            .map(|(target, value)| (target, None, value))
            .collect();
        writes.append(&mut state.pending);
        for (target, feature, value) in writes {
            let held = view::resolve_value(
                world,
                root,
                &state.eulers,
                state.view_target,
                &target,
                value,
            );
            if held.retained {
                state.held_pending.insert(target.clone(), value);
            }
            let Some(value) = held.value else { continue };
            apply_value(
                world,
                root,
                &mut state.eulers,
                &target,
                feature.as_deref(),
                value,
            );
        }
        world.entity_mut(root).insert(state);
    }
}

fn subtree(world: &World, root: Entity) -> Vec<Entity> {
    let mut result = Vec::new();
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        result.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    result
}

/// A hierarchy change can attach a whole pre-existing subtree. Stamp it in
/// the same frame, including children that did not themselves change parent.
/// Shared view parts own their aids layer, and selection may have joined a
/// content mesh to one or more mask layers; neither belongs to this pass.
fn layer_descendants(
    mut commands: Commands,
    changed: Query<Entity, Changed<ChildOf>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    faces: Query<&FaceState>,
    content: Query<(Option<&RenderLayers>, Has<GizmoPart>)>,
) {
    if changed.is_empty() {
        return;
    }
    let mut stamped = HashSet::new();
    for changed in &changed {
        let mut ancestor = changed;
        let layer = loop {
            if let Ok(face) = faces.get(ancestor) {
                break Some(face.layer);
            }
            match parents.get(ancestor) {
                Ok(parent) => ancestor = parent.parent(),
                Err(_) => break None,
            }
        };
        let Some(layer) = layer else { continue };
        for entity in std::iter::once(changed).chain(children.iter_descendants(changed)) {
            if !stamped.insert(entity) {
                continue;
            }
            let Ok((layers, aid)) = content.get(entity) else {
                continue;
            };
            if aid {
                continue;
            }
            let wanted = layers
                .into_iter()
                .flat_map(|layers| layers.iter())
                .filter(|layer| is_mask(*layer))
                .collect::<RenderLayers>()
                .with(layer);
            if layers != Some(&wanted) {
                commands.entity(entity).insert(wanted);
            }
        }
    }
}

fn index_face(world: &mut World, root: Entity, state: &mut FaceState) -> Result<bool, String> {
    let meta = world.get::<EntityInstance>(root).unwrap().meta.clone();
    let entities = subtree(world, state.scene);
    let mut by_name = HashMap::new();
    // Parents precede their children, so the deepest bearer of a duplicated
    // scene/node name wins, matching the GLB node rather than its scene root.
    for &entity in &entities {
        if let Some(name) = world.get::<Name>(entity) {
            by_name.insert(name.as_str().to_string(), entity);
        }
    }
    for (name, initial) in &state.initial {
        if let Some(&node) = by_name.get(name) {
            if let Some(mut transform) = world.get_mut::<Transform>(node) {
                if let Some(translation) = initial.translation {
                    transform.translation = Vec3::from_array(translation);
                }
                if let Some(rotation) = initial.rotation {
                    state.eulers.write(node, &mut transform.rotation, rotation);
                }
                if let Some(scale) = initial.scale {
                    transform.scale = Vec3::from_array(scale);
                }
            }
        }
    }
    let config = world.get::<FaceConfig>(root).unwrap().clone();
    let mut bindings = SceneBindings::default();
    let mut meshes_by_node: HashMap<String, Vec<Entity>> = HashMap::new();
    let mut morphs_by_node = HashMap::new();
    let mut styled = HashSet::new();
    for element in &meta.elements {
        let node = *by_name.get(&element.node_name).ok_or_else(|| {
            format!(
                "RobotData node {:?} is absent from its scene",
                element.node_name
            )
        })?;
        let mut meshes: Vec<_> = std::iter::once(node)
            .chain(
                world
                    .get::<Children>(node)
                    .into_iter()
                    .flat_map(|children| children.iter()),
            )
            .filter(|entity| world.get::<Mesh3d>(*entity).is_some())
            .collect();
        if meshes.is_empty() {
            if let Some(primitive) = element.primitive {
                let mesh = match primitive.shape {
                    PrimitiveShape::Circle => Circle::new(1.0).mesh().resolution(100).build(),
                    PrimitiveShape::Plane => Rectangle::new(1.0, 1.0).mesh().build(),
                };
                let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
                let [r, g, b] = primitive.fill;
                let material =
                    world
                        .resource_mut::<Assets<StandardMaterial>>()
                        .add(StandardMaterial {
                            base_color: Color::linear_rgba(r, g, b, primitive.opacity),
                            ..default()
                        });
                let primitive_entity = world
                    .spawn((
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        ChildOf(node),
                        RenderLayers::none().with(state.layer),
                    ))
                    .id();
                if let Some(mut transform) = world.get_mut::<Transform>(node) {
                    transform.scale = Vec3::new(primitive.size[0], primitive.size[1], 1.0);
                }
                meshes.push(primitive_entity);
            } else if element.kind != "group" {
                if let Some(mesh) = subtree(world, node)
                    .into_iter()
                    .find(|entity| world.get::<Mesh3d>(*entity).is_some())
                {
                    meshes.push(mesh);
                }
            }
        }
        let morph = subtree(world, node)
            .into_iter()
            .find(|entity| world.get::<MorphWeights>(*entity).is_some());
        if let Some(morph) = morph {
            morphs_by_node.insert(element.node_name.clone(), morph);
        }
        for &mesh in &meshes {
            if styled.insert(mesh) {
                style_material(world, mesh, element.material.as_deref(), &config);
            }
        }
        bindings.elements.insert(
            element.id.clone(),
            ElementTargets {
                node,
                mesh: meshes.first().copied(),
                morph,
            },
        );
        meshes_by_node.insert(element.node_name.clone(), meshes);
    }
    for &entity in &entities {
        if world.get::<Mesh3d>(entity).is_some() && styled.insert(entity) {
            style_material(world, entity, None, &config);
        }
    }
    for (id, binding) in &meta.animatables {
        let mut targets = Vec::new();
        for name in &binding.node_names {
            let Some(&node) = by_name.get(name) else {
                continue;
            };
            let element = meta
                .elements
                .iter()
                .find(|element| &element.node_name == name);
            let (landings, morph_index) = match &binding.feature {
                FeatureKind::Translation | FeatureKind::Rotation | FeatureKind::Scale => {
                    (vec![node], None)
                }
                FeatureKind::Morph(name_of_morph) => (
                    morphs_by_node.get(name).copied().into_iter().collect(),
                    element.and_then(|element| {
                        element
                            .morph_targets
                            .iter()
                            .position(|name| name == name_of_morph)
                    }),
                ),
                _ => (meshes_by_node.get(name).cloned().unwrap_or_default(), None),
            };
            targets.extend(landings.into_iter().map(|entity| SceneBinding {
                entity,
                feature: binding.feature.clone(),
                axis: binding.axis,
                morph_index,
            }));
        }
        if !targets.is_empty() {
            bindings.by_id.insert(id.clone(), targets);
        }
    }
    bindings.indexed = true;
    let mut animatables: Vec<_> = meta
        .animatables
        .keys()
        .map(|id| {
            (
                id.clone(),
                state
                    .animatable_names
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| id.clone()),
            )
        })
        .collect();
    animatables.sort();
    let mut instance = world.get_mut::<EntityInstance>(root).unwrap();
    instance.bindings = bindings;
    let face = instance.id.clone();
    let camera = instance.camera;
    state.materials = styled.into_iter().collect();
    world.entity_mut(root).insert(Visibility::Inherited);
    let has_target = matches!(
        world.get::<RenderTarget>(camera),
        Some(RenderTarget::Image(_))
    ) || (state.view_target
        && matches!(
            world.get::<RenderTarget>(camera),
            Some(RenderTarget::Window(_))
        ));
    world.get_mut::<Camera>(camera).unwrap().is_active = has_target;
    world.write_message(FaceEvent::Loaded { face, animatables });
    Ok(true)
}

fn configure_face(world: &mut World, root: Entity, state: &mut FaceState) {
    let config = world.get::<FaceConfig>(root).unwrap().clone();
    let instance = world.get::<EntityInstance>(root).unwrap();
    let camera = instance.camera;
    let (_, _, width, height) = instance.meta.root_bounds.unwrap_or((0.0, 0.0, 5.0, 4.0));
    let aspect = target_aspect(world, camera, state.view_target);
    state.framed_aspect = aspect;
    let size = match config.fit {
        Fit::Contain if aspect * height > width => Vec2::new(aspect * height, height),
        Fit::Contain => Vec2::new(width, width / aspect),
        Fit::Cover if aspect * height < width => Vec2::new(aspect * height, height),
        Fit::Cover => Vec2::new(width, width / aspect),
        Fit::Stretch => Vec2::new(width, height),
    } / config.zoom;
    world
        .entity_mut(camera)
        .insert(Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::Fixed {
                width: size.x.max(f32::EPSILON),
                height: size.y.max(f32::EPSILON),
            },
            ..OrthographicProjection::default_3d()
        }));
    world.get_mut::<Camera>(camera).unwrap().clear_color =
        ClearColorConfig::Custom(config.background);
    for &mesh in &state.materials {
        set_ambient(world, mesh, config.ambient);
    }
}

#[cfg(test)]
mod tests;
