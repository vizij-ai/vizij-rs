//! The head: Bevy systems rendering the face and applying the device's pose.
//!
//! Scene model matches the web renderer (`@vizij/render`): Z-up world, faces
//! in the XY plane layered along Z, orthographic camera fit to the authored
//! `rootBounds`, ambient-only lighting composed into unlit materials
//! ([`Surface`]: diffuse — scaled by `1 − metalness` for a `standard`
//! material — plus emissive, by the web's material kinds, [`Shading`]), sRGB
//! output, no tone mapping unless a face asks for one ([`tone`], composed into
//! the same materials), double-sided materials, opacity-driven alpha
//! blending. The page's [`ViewOptions`] frame every face; a face's own
//! [`FaceView`] overrides them for that face.
//!
//! A face enters as GLB bytes: meta reads the device's bundle, and the
//! render-only face layer loads its RobotData and scene. FaceAssets registers
//! both the layer and the compatibility source for plain glTF before the
//! asset plugin. Neither path touches a file system — the same on desktop,
//! in the browser and on Android. A face comes into view once
//! indexed, and is ready once the GPU has drawn every mesh visible to its
//! camera ([`EntityInstance::ready`], [`drawn`]). A mesh shown later, and
//! what is drawn over the meshes (captions, the selection outline), may
//! still compile when it first draws. The view answers each load, and tells
//! when each face is ready, as [`FaceEvent`] messages a front end reads.
//!
//! A face's entity carries the shared [`EntityInstance`] — its id, metadata,
//! GLB, joins to the scene, camera and readiness — so the shared layer's
//! systems see it as they see any instance, and beside it a [`Face`] with
//! what is vizij's: the bundle, the device's rig, the slot and the pose
//! state.
//! [`snapshot`] renders offscreen and reads the pixels back; [`frames`]
//! publishes what is rendered into the device's store, and [`diagnostics`]
//! the device's health.
//!
//! With the `captions` feature, each face shows the face standard's caption
//! over it ([`captions`]).
//!
//! What an authoring front end asks of the view beyond the device's pose
//! is the shared layer's, so a face picks and outlines exactly as a robot
//! does in a scene that embeds the same layer: a click resolved to the
//! element under it or to a miss, as a [`Picked`] message
//! ([`arora_visuals::pick`]); the outline of the elements it has selected
//! ([`ViewEvent::SetSelection`] into [`Selections`], drawn by
//! [`arora_visuals::outline`] through every face camera's [`OutlineView`]);
//! rig outputs held against the device ([`hold`]); a static feature set
//! in place ([`ViewEvent::SetStaticFeature`]); and controls a driver adds by
//! keys of its own ([`ViewEvent::Control`], [`arora_visuals::control`]), with
//! where they stand on screen in the shared [`Overlay`]. What the view cannot
//! see of a drag for itself comes from the front end too: a cancel
//! ([`ViewEvent::CancelDrag`]) and the modifier keys held ([`HeldModifiers`]).
//!
//! **The host that embeds the view hears the picks and the controls**, as
//! the shared layer has it: the picks it reads from the [`Picked`] messages,
//! keeping those whose instance is one of its faces, and the drags and
//! presses it drains from [`ControlEvents`] and [`ControlPresses`]. The view
//! drains neither, since a host embedding it beside another consumer of the
//! shared layer — a robot scene, say — drains them once for both.
//!
//! The face's world is already the drivers' frame, Z up, so its controls
//! speak in it unturned. A transform control on a face is used through the
//! face's own camera; a goal names the face it is used through by its id,
//! the [`ControlView`] of the camera of the face showing under it, and one
//! sent while a load into the id is unanswered waits for the face showing
//! after it ([`name_control_views`]). A face is authored in units of its
//! own, tens of them across, so its controls are sized on screen
//! ([`FACE_CONTROL_SIZE`]) rather than in the world, unless a driver sizes
//! one itself.

#[cfg(feature = "captions")]
pub mod captions;
pub mod diagnostics;
pub mod frames;
pub use arora_visuals::hold;
mod layer;
pub mod meta;
#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use arora_graphics_types::as_color_rgba;
use bevy::asset::io::memory::{Dir, MemoryAssetReader};
use bevy::asset::io::AssetSourceBuilder;
use bevy::asset::AssetApp;
use bevy::camera::{
    CameraOutputMode, CameraProjection, Projection, RenderTarget, ScalingMode, SubCameraView,
    Viewport,
};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::ecs::system::SystemParam;
use bevy::gltf::GltfAssetLabel;
use bevy::math::Vec3A;
use bevy::mesh::morph::MorphWeights;
use bevy::prelude::*;
use bevy::render::render_resource::BlendState;
use vizij_api_core::value::{as_bool, as_float, as_vec3, as_vector};
use vizij_api_core::Value;

pub use arora_visuals::binding::{ElementTargets, SceneBinding, SceneBindings};
use arora_visuals::control::{
    ControlCommand, ControlCommands, ControlSize, ControlView, Controls, ControlsPlugin, Modifiers,
};
pub use arora_visuals::control::{ControlEvents, ControlPresses};
use arora_visuals::drawn;
use arora_visuals::euler::EulerWrites;
use arora_visuals::instance::{ClearCamera, InstanceIndex, InstanceSystems};
pub use arora_visuals::instance::{EntityInstance, Superseded, ViewOf, CLEAR_ORDER};
use arora_visuals::outline::{OutlinePlugin, OutlineView};
pub use arora_visuals::overlay::Overlay;
use arora_visuals::overlay::OverlayPlugin;
use arora_visuals::pick::PickPlugin;
pub use arora_visuals::pick::Picked;
use arora_visuals::select::{Selection, Selections};
pub use arora_visuals::tone::ToneMapping;
use arora_visuals::transform_gizmo::{GizmoDrags, GizmoSize, TransformGizmoPlugin};
use arora_visuals::value::Decoded;
use hold::{HoldTarget, Holds};
use meta::{AssetMeta, Binding, FaceMeta, FeatureKind, PrimitiveShape};

/// The in-memory source for plain glTF compatibility. RobotData faces are
/// served by the face layer's own source; both are registered before the
/// asset plugin. A compatibility scene loads from mem until unloaded.
#[derive(Resource, Clone)]
pub struct FaceAssets {
    dir: Dir,
    /// Paths are never reused: the asset server caches a handle by its path,
    /// and a face pushed under a path another face had would load stale.
    pushes: Arc<AtomicU32>,
}

impl FaceAssets {
    /// The asset source's name, the scheme of every face's asset path.
    pub const SOURCE: &'static str = "mem";

    /// Register the face layer and memory source before DefaultPlugins,
    /// which the asset plugin's construction requires. The returned clone
    /// serves compatibility GLBs through the same memory source.
    pub fn register(app: &mut App) -> Self {
        layer::register(app);
        let assets = Self {
            dir: Dir::default(),
            pushes: Arc::new(AtomicU32::new(0)),
        };
        let dir = assets.dir.clone();
        app.register_asset_source(
            Self::SOURCE,
            AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
        );
        app.insert_resource(assets.clone());
        assets
    }

    /// Serve `glb` under a fresh path named after `name`; the path to load
    /// the scene from.
    pub fn push(&self, name: &str, glb: Vec<u8>) -> String {
        let n = self.pushes.fetch_add(1, Ordering::SeqCst);
        let path = format!("{name}-{n}.glb");
        self.dir.insert_asset(Path::new(&path), glb);
        path
    }

    /// Stop serving the GLB at `path`.
    pub fn remove(&self, path: &str) {
        // A pending layer-backed load owns no compatibility asset.
        if !path.is_empty() {
            self.dir.remove_asset(Path::new(path));
        }
    }

    /// The scene asset of the GLB served at `path`.
    fn scene(path: &str) -> bevy::asset::AssetPath<'static> {
        GltfAssetLabel::Scene(0).from_asset(format!("{}://{path}", Self::SOURCE))
    }
}

/// What the view tells its front end about each load, as [`FaceEvent`]s.
///
/// **Every load is answered once, and an instance's loads in the order they
/// were asked for**: [`FaceEvent::Loaded`] once its scene is indexed, or
/// [`FaceEvent::LoadFailed`] when its scene fails to load, a later load under
/// the same id replaces it first, or the id is unloaded. A front end that
/// queues its loads per id settles the oldest with each answer. Then, for a
/// loaded face still current, [`FaceEvent::Ready`] once it is drawn.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum FaceEvent {
    /// The face's scene spawned and is indexed: its elements are joined to
    /// their nodes, by `(id, name)` as its RobotData declares them. It draws
    /// in its place once ready; a face it replaces draws until then.
    Loaded {
        face_id: String,
        elements: Vec<(String, String)>,
    },
    /// The load did not finish, and why. Whatever the id showed still shows.
    LoadFailed { face_id: String, error: String },
    /// The face draws in its place from this frame. `drawn` is false when
    /// readiness gave up waiting to see every visible mesh drawn
    /// ([`drawn`]), and the face was made ready as it draws.
    Ready { face_id: String, drawn: bool },
}

/// How big a control on a face is, unless its driver says: on screen, since a
/// face's units are its author's and a size in them would be a guess.
pub const FACE_CONTROL_SIZE: GizmoSize = GizmoSize::Pixels(80.0);

/// Why a load was answered with [`FaceEvent::LoadFailed`] without its scene
/// failing: a later load into the same id came first. Worded as the robot
/// scene's host words the same answer, so a page driving both reads one
/// vocabulary.
pub const REPLACED: &str = "replaced by a later load before it finished loading";
/// Why a load was answered with [`FaceEvent::LoadFailed`] when its id was
/// unloaded first. A front end that settles a load at the unload, before the
/// view's answer arrives, says the same.
pub const UNLOADED: &str = "its instance was unloaded before it finished loading";

/// Where one load stands in what the view has told its front end
/// ([`FaceEvent`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Pending,
    Loaded,
}

/// On a face spawned by [`ViewEvent::LoadFace`]: what its load has been
/// answered, so each answer is sent once.
#[derive(Component)]
pub struct LoadReport {
    /// The order loads were asked in, across ids: which of two faces under
    /// one id is the newer.
    serial: u64,
    answer: Answer,
}

/// What of a face shown by the view is vizij's own, beside the shared
/// [`EntityInstance`] on the same entity: the bundle the device runs, the
/// device's rig feed, the slot the face stands in and its pose state. The
/// instance carries the id, the metadata, the GLB, the joins to the scene,
/// the camera ([`ViewOf`]) and whether it is ready.
#[derive(Component)]
pub struct Face {
    /// The face's `VIZIJ_bundle` ([`FaceMeta::bundle`]): its graphs, programs
    /// and neutral pose, and the rig prefix its keys sit under.
    pub bundle: vizij_arora_host::Bundle,
    /// The device driving it; the view reads its pose each frame.
    pub rig: vizij_arora_hal::RigHal,
    /// The slot the face occupies in the world: faces stand [`SLOT_STRIDE`]
    /// apart along X, each with its camera over it, so a camera sees only
    /// its own face and a pointer ray from it meets no other.
    pub slot: usize,
    /// What applying the device's pose keeps between frames.
    pub pose: PoseState,
}

/// What applying a face's pose keeps between frames: what each animatable
/// last landed, which ones contend for a target, the triples per-axis writes
/// assemble, and the materials the face's tone mapping goes over. Reset when
/// the face is indexed.
#[derive(Default)]
pub struct PoseState {
    /// animatable id → the value last applied to the scene, what a held
    /// component keeps ([`hold`]), and what a pose that has not changed
    /// since leaves alone.
    shown: HashMap<String, Decoded>,
    /// The animatables that share their target — an entity's feature, a
    /// morph target — with another, one of them binding it whole: each lands
    /// over the others, so every one lands every frame, as the last landed
    /// is what shows.
    contended: HashSet<String>,
    /// Whether something other than the pose landed on the scene since the
    /// last frame (a static feature): the next frame lands the whole pose
    /// again, over it.
    reland: bool,
    /// The euler angles each rotation was last written from, by the node it
    /// landed on: a per-axis rotation write replaces one of them and keeps
    /// the other two, which a quaternion read back would not return once the
    /// pitch leaves ±π/2. Every other triple reads back exactly, so a
    /// per-axis write to one starts from what the scene shows. Its nodes are
    /// the face's own, which live as long as the face's scene does, and this
    /// state is replaced whole when the face is indexed, so nothing of a
    /// scene that went is kept.
    eulers: EulerWrites,
    /// The meshes whose materials the view composes ([`Surface`]): what the
    /// face's tone mapping goes over.
    surfaces: Vec<Entity>,
}

/// A change the view applies, sent by whatever fronts the device.
pub enum ViewEvent {
    /// Show a face under `face_id`: its metadata, its GLB bytes and the rig
    /// feed of the device driving it. A face already shown under that id is
    /// replaced — the device restarted on new graphs, the view swaps over.
    LoadFace {
        face_id: String,
        meta: Box<FaceMeta>,
        glb: Vec<u8>,
        rig: vizij_arora_hal::RigHal,
    },
    /// Take the face down: its scene, its camera, its GLB.
    UnloadFace { face_id: String },
    /// Draw the face into a rectangle of the target, in physical pixels from
    /// the target's top-left corner; `None` gives it the whole target again.
    /// How several faces share one window or canvas. The rectangle is any
    /// rectangle: the face is framed on all of it, and the part inside the
    /// target is what draws, so a rectangle reaching past an edge shows its
    /// face cut off there, and an empty one or one wholly outside the target
    /// draws nothing.
    PlaceFace {
        face_id: String,
        rect: Option<IRect>,
    },
    /// A new background color, as sRGB bytes.
    Background([u8; 3]),
    /// Frame and tone-map the face by `view`, in place of the face's previous
    /// view. Kept across the face's reloads, like its placement.
    SetFaceView { face_id: String, view: FaceView },
    /// Outline these elements of the face (RobotData element ids); an empty
    /// list clears the selection. A selected group outlines every element
    /// mesh under it. Kept across the face's reloads.
    SetSelection {
        face_id: String,
        elements: Vec<String>,
    },
    /// Hold rig outputs of the face against its device: a held animatable,
    /// or one component of it, keeps the value it shows while the device
    /// writes on ([`hold`]). Kept across the face's reloads.
    Hold {
        face_id: String,
        targets: Vec<HoldTarget>,
    },
    /// Let held outputs follow the device again; `None` releases them all.
    Release {
        face_id: String,
        targets: Option<Vec<HoldTarget>>,
    },
    /// What the device composed for the face under `face_id`: the paths its
    /// composition writes from more than one source, which the face's
    /// diagnostics report ([`diagnostics`]). Kept across the face's reloads
    /// until the next one says otherwise.
    Composed {
        face_id: String,
        contended: Vec<vizij_arora_host::Contention>,
    },
    /// Set one feature of an element in place — a static feature, which no
    /// device output drives — by its RobotData name (`translation`,
    /// `color`, a per-axis `translation.x`, a morph target's name, …).
    /// Applied once the face is
    /// indexed; a reload shows whatever its GLB carries.
    SetStaticFeature {
        face_id: String,
        element_id: String,
        feature: String,
        value: Value,
    },
    /// Add, remove, show, move or change a control, by the driver's key for
    /// it ([`arora_visuals::control`]). A control on a face names it by its
    /// id, and a goal names the face it is used through as its view; either
    /// sent while a load into the id is unanswered waits for the load, and
    /// lands on the face showing after it. The controls on a face, and the
    /// goals used through it, go when it does, unloaded or replaced by a
    /// reload, as a robot's do on a swap: a driver adds them again to the
    /// face that replaced it.
    Control(ControlCommand),
    /// Abandon the drag in hand on a control, if there is one: it closes
    /// with a `cancel` event, and nothing more is sent for it, the button
    /// coming up included ([`GizmoDrags::cancel_drag`]). For what the view
    /// cannot see itself — Escape, the window losing focus, a cancelled
    /// pointer, the page hidden. Taken in the frame's intake, before the
    /// gizmos handle the pointer in it.
    CancelDrag,
}

/// The modifier keys a front end last said were held, waiting for the next
/// frame to stamp them on each control event from then on ([`Modifiers`]).
/// The front end reads them from its own pointer and key events, since the
/// view's keyboard state is stale whenever its window lacks focus.
///
/// One state rather than a request on the [`ViewEvents`] queue: a page may
/// set it on every pointer event while no frame runs, and only the last can
/// reach an event, so a later set replaces one still waiting rather than
/// queueing behind it. Taking it out of order with the queued requests is
/// harmless, since none of them reads what is held.
#[derive(Resource, Clone, Default)]
pub struct HeldModifiers(Arc<Mutex<Option<Modifiers>>>);

impl HeldModifiers {
    /// Say which keys are held, replacing any state still waiting.
    pub fn set(&self, held: Modifiers) {
        if let Ok(mut waiting) = self.0.lock() {
            *waiting = Some(held);
        }
    }

    fn take(&self) -> Option<Modifiers> {
        self.0.lock().ok().and_then(|mut waiting| waiting.take())
    }
}

/// How one face is framed and tone-mapped, over the page's [`ViewOptions`]:
/// a framing field left `None` takes the page's (and the GLB's authored
/// rootBounds), so several faces on one target can each be framed their own
/// way.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceView {
    /// The world rectangle the camera frames instead of the authored
    /// rootBounds: `(center x, center y, width, height)`, as
    /// [`AssetMeta::root_bounds`]. Positive sizes.
    pub bounds: Option<(f32, f32, f32, f32)>,
    /// How the bounds fit the face's rectangle.
    pub fit: Option<Fit>,
    /// Magnification after the fit, per axis. Positive.
    pub zoom: Option<Vec2>,
    /// The curve the face's colors go through; none by default.
    pub tone_mapping: ToneMapping,
}

/// Each face's own view ([`ViewEvent::SetFaceView`]), by face id; kept apart
/// from the faces so a view survives the face's reload.
#[derive(Resource, Default)]
struct FaceViews(HashMap<String, FaceView>);

/// Where each face's safe area — the bounds its camera frames — lies on the
/// target, in logical pixels from the target's top-left corner, as of the
/// last frame; by face id. The rectangle can reach past the face's own
/// rectangle when a zoom crops the bounds, and past the target with a
/// rectangle that does. A face placed on an empty rectangle has none.
#[derive(Resource, Default)]
pub struct SafeAreas(pub HashMap<String, Rect>);

/// What a face's camera frames, in effect: its own view's fields where set,
/// else the page's options and the GLB's authored rootBounds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Framing {
    center: Vec2,
    size: Vec2,
    fit: Fit,
    zoom: Vec2,
}

impl Framing {
    fn of(meta: &AssetMeta, options: &ViewOptions, view: Option<&FaceView>) -> Self {
        let (cx, cy, width, height) = view
            .and_then(|view| view.bounds)
            .or(meta.root_bounds)
            .unwrap_or((0.0, 0.0, 5.0, 4.0));
        Self {
            center: Vec2::new(cx, cy),
            size: Vec2::new(width, height),
            fit: view.and_then(|view| view.fit).unwrap_or(options.fit),
            zoom: view.and_then(|view| view.zoom).unwrap_or(options.zoom),
        }
    }
}

/// Each face's composition as its device reported it
/// ([`ViewEvent::Composed`]): the contended paths, by face id.
#[derive(Resource, Default)]
pub struct Compositions(pub HashMap<String, Vec<vizij_arora_host::Contention>>);

/// The front ends' requests, drained each frame ([`ViewEvent`]).
#[derive(Resource)]
pub struct ViewEvents(pub Mutex<Receiver<ViewEvent>>);

/// Where each face draws, by face id ([`ViewEvent::PlaceFace`]); a face
/// without an entry, or with `None`, draws over the whole target — the
/// single face of a window, a snapshot or a page that never places it. Kept
/// apart from the faces so a placement survives the face's reload.
#[derive(Resource, Default)]
struct Placements(HashMap<String, Option<IRect>>);

/// Static feature values waiting for their face to be indexed, by face id
/// ([`ViewEvent::SetStaticFeature`]).
#[derive(Resource, Default)]
struct PendingStatics(HashMap<String, Vec<(String, String, Value)>>);

/// Whether every requested face is ready ([`EntityInstance::ready`]) — and
/// at least one is. What a snapshot waits for before it captures.
pub fn all_faces_ready(app: &mut App) -> bool {
    let mut faces = app.world_mut().query::<&EntityInstance>();
    let mut any = false;
    for face in faces.iter(app.world()) {
        if !face.ready {
            return false;
        }
        any = true;
    }
    any
}

/// How the camera fits the face's authored rootBounds into the viewport.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "desktop", derive(clap::ValueEnum))]
pub enum Fit {
    /// The whole bounds stay visible; the window's excess axis shows
    /// background — the web renderer's behavior.
    Contain,
    /// The bounds fill the window; the excess axis is cropped — for a full
    /// screen whose aspect ratio the face does not control.
    Cover,
    /// The bounds fill the window on both axes, each scaled on its own — the
    /// face distorts to the window's aspect ratio instead of being cropped or
    /// letterboxed.
    Stretch,
}

/// View options (the CLI's rendering knobs).
#[derive(Resource, Clone)]
pub struct ViewOptions {
    /// Background clear color.
    pub background: Color,
    /// How the face fits the window.
    pub fit: Fit,
    /// Magnification applied after the fit, per axis (x = width, y = height),
    /// about the face's center; 1 is the bare fit. Positive.
    pub zoom: Vec2,
    /// three.js-style ambient light intensity (the web uses π/2). Materials
    /// render unlit with their albedo scaled by `intensity/π` in linear space
    /// — exactly the web's ambient-Lambert pipeline (verified pixel-exact
    /// against the web renderer on Quori).
    pub ambient: f32,
    /// Render pure albedo (equivalent to ambient = π).
    pub unlit: bool,
}

impl ViewOptions {
    /// The linear-space albedo factor implementing the ambient model.
    pub fn albedo_factor(&self) -> f32 {
        if self.unlit {
            1.0
        } else {
            self.ambient / std::f32::consts::PI
        }
    }
}

/// How a material takes the ambient light, by the web's material kinds
/// (RobotData's `material`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shading {
    /// `standard` (`MeshStandardMaterial`): the diffuse term scaled by
    /// `1 − metalness`, plus emissive.
    #[default]
    Standard,
    /// `phong` and `lambert`: the diffuse term plus emissive. Neither has a
    /// metalness — their GLB material carries a `metallicFactor` all the same
    /// (three's exporter writes 0.5 for a material that is not a standard
    /// one) — and phong's specular highlight needs a direct light.
    Diffuse,
    /// `basic` (`MeshBasicMaterial`): its base color, unlit.
    Basic,
}

impl Shading {
    /// The shading of an element declaring `material`; a kind the view does
    /// not draw otherwise shades as `standard`.
    pub fn of(material: Option<&str>) -> Self {
        match material {
            Some("basic") => Shading::Basic,
            Some("phong" | "lambert") => Shading::Diffuse,
            _ => Shading::Standard,
        }
    }
}

/// What a mesh's material is made of, in the web's terms: the inputs its
/// unlit color is composed from. Kept per mesh so a change to any one of
/// them recomposes the whole, and initialised from the GLB material so a
/// face whose look is authored into the material (a metallic plate, an
/// emissive feature) reads right before its rig writes a thing.
///
/// The composition is what three's pipeline makes of a material under one
/// ambient light and no environment map, by its [`Shading`]: the diffuse
/// term is the base color scaled by the ambient factor — and for a
/// `standard` material by `1 − metalness` (a metal has no diffuse, and with
/// nothing to reflect it is black) — the emissive term adds on top, and
/// roughness, shininess and specular change nothing. A `basic` material is
/// its base color alone.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct Surface {
    /// Linear RGB (three's `color`).
    pub base: [f32; 3],
    pub opacity: f32,
    pub metalness: f32,
    /// Linear RGB (three's `emissive`).
    pub emissive: [f32; 3],
    pub emissive_intensity: f32,
    /// The ambient factor, `ambient/π`; 1 for a `basic` material.
    pub factor: f32,
    pub shading: Shading,
    /// The face's tone mapping, applied to the composed color.
    pub tone: ToneMapping,
}

impl Surface {
    /// The material as the GLB loader read it.
    fn from_material(
        material: &StandardMaterial,
        factor: f32,
        shading: Shading,
        tone: ToneMapping,
    ) -> Self {
        let base = material.base_color.to_linear();
        Self {
            base: [base.red, base.green, base.blue],
            opacity: base.alpha,
            metalness: material.metallic,
            emissive: [
                material.emissive.red,
                material.emissive.green,
                material.emissive.blue,
            ],
            emissive_intensity: 1.0,
            factor,
            shading,
            tone,
        }
    }

    /// The unlit color the material renders with, tone-mapped.
    pub fn color(&self) -> Color {
        let rgb = if self.shading == Shading::Basic {
            self.base
        } else {
            let diffuse = match self.shading {
                Shading::Standard => (1.0 - self.metalness) * self.factor,
                _ => self.factor,
            };
            let mut rgb = [0.0; 3];
            for (i, channel) in rgb.iter_mut().enumerate() {
                *channel = self.base[i] * diffuse + self.emissive[i] * self.emissive_intensity;
            }
            rgb
        };
        let rgb = self.tone.apply(rgb);
        Color::LinearRgba(LinearRgba {
            red: rgb[0],
            green: rgb[1],
            blue: rgb[2],
            alpha: self.opacity,
        })
    }

    /// Write the composed color onto the material, with the alpha mode the
    /// opacity calls for.
    fn apply(&self, material: &mut StandardMaterial) {
        material.base_color = self.color();
        material.alpha_mode = if self.opacity < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };
    }
}

/// When present, the view camera renders into this offscreen image instead of
/// a window (snapshot mode).
/// When present, every face camera renders into this offscreen image
/// instead of a window (snapshot and headless modes).
#[derive(Resource, Clone)]
pub struct OffscreenTarget(pub Handle<Image>);

/// The distance between two faces' slots along X. A face spans a few units
/// (its authored bounds), so slots this far apart never share a camera's
/// frustum.
///
/// The device's world positions remain separated for both rendering paths.
/// RobotData faces also have the render-only layer's separate content layers;
/// plain glTF shares the default content layer. Each camera's selection mask
/// and outline use the shared layer's reserved view layers.
pub const SLOT_STRIDE: f32 = 1000.0;

/// The slots in use, so an unloaded face's slot goes back to the pool.
#[derive(Resource, Default)]
struct Slots(Vec<usize>);

impl Slots {
    fn take(&mut self) -> usize {
        let slot = (0..)
            .find(|slot| !self.0.contains(slot))
            .expect("a free slot");
        self.0.push(slot);
        slot
    }

    fn release(&mut self, slot: usize) {
        self.0.retain(|used| *used != slot);
    }
}

/// Where a slot's face stands.
fn slot_origin(slot: usize) -> Vec3 {
    Vec3::new(slot as f32 * SLOT_STRIDE, 0.0, 0.0)
}

pub struct ViewPlugin;

impl Plugin for ViewPlugin {
    fn build(&self, app: &mut App) {
        // A GLB spawns as a `WorldAsset`: its stored world is copied into the
        // app's through the type registry, one `ReflectComponent` per
        // component, so every component type a face GLB carries has to be
        // registered here — the engine registers none on its own (automatic
        // registration of every reflected type is left out of the build for
        // its size).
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
            .register_type::<MorphWeights>()
            .register_type::<bevy::mesh::morph::MeshMorphWeights>()
            .register_type::<bevy::gltf::GltfSceneName>()
            .register_type::<bevy::gltf::GltfMeshName>()
            .register_type::<bevy::gltf::GltfMaterialName>()
            .register_type::<bevy::gltf::GltfExtras>()
            .register_type::<bevy::gltf::GltfMeshExtras>()
            .register_type::<bevy::gltf::GltfMaterialExtras>();
        // Picking casts its own ray over the morphed meshes on a click
        // ([`arora_visuals::pick`]); Bevy's picking only delivers the press
        // and release, through the window backend every press reaches when
        // no other backend reports a hit, so no mesh picking backend is
        // added.
        app.init_resource::<Slots>()
            .init_resource::<Placements>()
            .init_resource::<FaceViews>()
            .init_resource::<SafeAreas>()
            .init_resource::<PendingStatics>()
            .init_resource::<Holds>()
            .init_resource::<Compositions>()
            .init_resource::<HeldModifiers>()
            .add_message::<FaceEvent>()
            .add_plugins((
                drawn::DrawnPlugin,
                PickPlugin,
                OutlinePlugin,
                ControlsPlugin,
                TransformGizmoPlugin,
                OverlayPlugin,
            ))
            .add_observer(mark_spawned)
            .add_systems(
                Update,
                (
                    answering_systems(),
                    (
                        // Before the cameras are placed, so a face made ready
                        // draws in its place from the frame it is ready.
                        (drawn::ready_drawn_instances, report_ready).chain(),
                        clear_target,
                        place_cameras,
                        frame_cameras,
                        index_faces,
                        retire_superseded,
                        name_control_views,
                    )
                        .chain()
                        .in_set(InstanceSystems::Index),
                    (apply_statics, tone_faces, apply_poses)
                        .chain()
                        .in_set(InstanceSystems::Apply),
                    measure_safe_areas.in_set(InstanceSystems::Derive),
                )
                    .chain()
                    .in_set(ViewSystems),
            );
        layer::install(app);
        #[cfg(feature = "captions")]
        app.add_plugins(captions::CaptionsPlugin);
    }
}

/// Refuses a control add a face can never place, where it is asked for, with
/// an error the driver hears, rather than accepting it to wait for good:
///
/// - **A joint control.** A face has no scene-style joints for one to drive.
///   A face's rig, when it has one, is more likely a skeleton of bones than
///   joints, and its control will take another form.
/// - **A goal that names no `view`.** A goal on a face is used through the
///   face's camera, named by its id, and the view marks no camera as the one
///   a goal naming none is used through: every face has a camera of its own,
///   so taking one would be a guess. Accepted, such a goal would wait for a
///   camera that never comes, and hold every later command under its key.
pub fn refuse_controls(command: &ControlCommand) -> Result<(), String> {
    use arora_visuals::control::{Control, Target};
    match command {
        ControlCommand::Add {
            key,
            control: Control::Joint { instance, .. },
        } => Err(format!(
            "joint control {key:?} on {instance:?} refused: a Vizij has no joints"
        )),
        ControlCommand::Add {
            key,
            control:
                Control::Transform {
                    target: Target::Goal { view: None, .. },
                    ..
                },
        } => Err(format!(
            "goal {key:?} refused: it names no view, and a goal on a Vizij names \
             the instance it is used through as its view"
        )),
        _ => Ok(()),
    }
}

/// The view's systems in `Update`, for a host sharing the app to order its
/// own against. Each stage of the view's chain sits in the shared
/// [`InstanceSystems`] stage it belongs to: the front ends' requests in
/// `Intake`; readiness, camera placement and the faces' indexing in `Index`;
/// static features, tone and poses in `Apply`; safe areas in `Derive`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ViewSystems;

/// The systems that take the front ends' requests and answer loads. In
/// `Intake`, which the shared layer orders before the controls' commands, so
/// a control sent with its face's load finds the face.
fn answering_systems() -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    (apply_view_events, fail_unloadable_scenes)
        .chain()
        .in_set(InstanceSystems::Intake)
        .before(vizij_face_layer::FaceLayerSystems)
}

/// What the front ends set on a face that is kept across its reloads, for
/// [`apply_view_events`], and taken away when the face is unloaded.
#[derive(SystemParam)]
struct KeptByFace<'w> {
    selections: ResMut<'w, Selections>,
    holds: ResMut<'w, Holds>,
    statics: ResMut<'w, PendingStatics>,
    compositions: ResMut<'w, Compositions>,
}

/// What [`apply_view_events`] hands the controls: commands go on their
/// queue, an unload takes off what was waiting for its face, and a front
/// end's cancel and modifier keys reach the drags.
#[derive(SystemParam)]
struct ControlQueue<'w> {
    commands: ResMut<'w, ControlCommands>,
    placed: Res<'w, Controls>,
    drags: ResMut<'w, GizmoDrags>,
    modifiers: ResMut<'w, Modifiers>,
    held: Res<'w, HeldModifiers>,
}

/// Where [`apply_view_events`] answers loads, and the count that orders them
/// ([`LoadReport::serial`]).
#[derive(SystemParam)]
struct Answers<'w, 's> {
    events: MessageWriter<'w, FaceEvent>,
    serial: Local<'s, u64>,
}

/// Apply the front ends' requests: load, reload or unload a face, place it
/// or set its view, recolor the background, and the authoring requests —
/// selection, holds, static features. A load under an id already shown
/// supersedes the face there rather than unloading it: the old scene draws
/// until the new one is ready ([`retire_superseded`]). A face whose load is
/// still unanswered never drew, so a load or an unload under its id takes
/// it down at once and answers it ([`FaceEvent::LoadFailed`]).
#[allow(clippy::too_many_arguments)]
fn apply_view_events(
    events: Option<Res<ViewEvents>>,
    assets: Res<FaceAssets>,
    mut options: ResMut<ViewOptions>,
    offscreen: Option<Res<OffscreenTarget>>,
    mut frame_config: Option<ResMut<frames::FrameConfig>>,
    mut slots: ResMut<Slots>,
    mut placements: ResMut<Placements>,
    mut views: ResMut<FaceViews>,
    kept: KeptByFace,
    mut commands: Commands,
    faces: Query<(Entity, &EntityInstance, &Face, Option<&LoadReport>)>,
    index: Res<InstanceIndex>,
    asset_server: Res<AssetServer>,
    mut told: Answers,
    mut controls: ControlQueue,
) {
    let KeptByFace {
        mut selections,
        mut holds,
        mut statics,
        mut compositions,
    } = kept;
    if let Some(held) = controls.held.take() {
        controls.modifiers.set_if_neq(held);
    }
    let Some(events) = events else { return };
    let Ok(receiver) = events.0.lock() else {
        return;
    };
    // What this drain changed that the query does not show until the
    // drain's commands apply: the faces it took down, and those it spawned.
    let mut gone = HashSet::new();
    let mut spawned: Vec<(String, Entity, Entity, String, usize)> = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        match event {
            ViewEvent::Background([r, g, b]) => {
                options.background = Color::srgb_u8(r, g, b);
            }
            ViewEvent::LoadFace {
                face_id,
                meta,
                glb,
                rig,
            } => {
                for (entity, instance, face, report) in
                    faces.iter_many(index.all(&face_id)).flatten()
                {
                    if gone.contains(&entity) {
                        continue;
                    }
                    if report.is_some_and(|report| report.answer == Answer::Pending) {
                        gone.insert(entity);
                        despawn_face(entity, instance, face, &assets, &mut slots, &mut commands);
                        told.events.write(FaceEvent::LoadFailed {
                            face_id: face_id.clone(),
                            error: REPLACED.into(),
                        });
                    } else {
                        commands.entity(entity).insert(Superseded);
                    }
                }
                for _ in
                    take_down_spawned(&mut spawned, &face_id, &assets, &mut slots, &mut commands)
                {
                    told.events.write(FaceEvent::LoadFailed {
                        face_id: face_id.clone(),
                        error: REPLACED.into(),
                    });
                }
                let slot = slots.take();
                // Plain glTF remains a compatibility path; the face layer
                // intentionally requires RobotData elements.
                let rendered_by_layer = !meta.asset.elements.is_empty();
                let mut glb = Some(glb);
                let asset_path = if rendered_by_layer {
                    String::new()
                } else {
                    assets.push(&face_id, glb.take().unwrap())
                };
                // The published frames are stamped in the loaded face's own
                // frame, so they follow the face.
                if let Some(config) = frame_config.as_mut() {
                    config.face_frame_id = frames::default_frame_id(&meta);
                }
                log::info!(
                    "face {face_id}: loading {} ({} elements) in slot {slot}",
                    meta.bundle.face_id.as_deref().unwrap_or("an unnamed face"),
                    meta.elements.len()
                );
                let camera = commands
                    .spawn(camera_for(
                        Framing::of(&meta, &options, views.0.get(&face_id)),
                        slot,
                        offscreen.as_deref(),
                    ))
                    .id();
                let FaceMeta { asset, bundle } = *meta;
                let face = commands
                    .spawn((
                        EntityInstance {
                            id: face_id.clone(),
                            asset_path: asset_path.clone(),
                            meta: asset,
                            bindings: SceneBindings::default(),
                            camera,
                            draw_order: drawing_order(slot),
                            ready: false,
                        },
                        Face {
                            bundle,
                            rig,
                            slot,
                            pose: PoseState::default(),
                        },
                        LoadReport {
                            serial: *told.serial,
                            answer: Answer::Pending,
                        },
                        Transform::from_translation(slot_origin(slot)),
                        // In view once indexed ([`index_faces`]).
                        Visibility::Hidden,
                    ))
                    .id();
                if rendered_by_layer {
                    layer::load(
                        &mut commands,
                        face,
                        *told.serial,
                        glb.take().unwrap(),
                        &options,
                    );
                } else {
                    commands.spawn((
                        WorldAssetRoot(asset_server.load(FaceAssets::scene(&asset_path))),
                        ChildOf(face),
                    ));
                }
                *told.serial += 1;
                commands.entity(camera).insert((
                    ViewOf(face),
                    // Named for goals once its load is answered `Loaded`
                    // ([`name_control_views`]).
                    ControlSize {
                        transform: Some(FACE_CONTROL_SIZE),
                        joint: Some(FACE_CONTROL_SIZE),
                    },
                ));
                spawned.push((face_id, face, camera, asset_path, slot));
            }
            ViewEvent::UnloadFace { face_id } => {
                for (entity, instance, face, report) in
                    faces.iter_many(index.all(&face_id)).flatten()
                {
                    if gone.insert(entity) {
                        despawn_face(entity, instance, face, &assets, &mut slots, &mut commands);
                        if report.is_some_and(|report| report.answer == Answer::Pending) {
                            told.events.write(FaceEvent::LoadFailed {
                                face_id: face_id.clone(),
                                error: UNLOADED.into(),
                            });
                        }
                        log::info!("face {face_id}: unloaded");
                    }
                }
                for _ in
                    take_down_spawned(&mut spawned, &face_id, &assets, &mut slots, &mut commands)
                {
                    told.events.write(FaceEvent::LoadFailed {
                        face_id: face_id.clone(),
                        error: UNLOADED.into(),
                    });
                }
                // Controls on the face, and goals used through its camera,
                // which is named by its id.
                controls
                    .commands
                    .forget_instance(&face_id, &controls.placed);
                controls.commands.forget_view(&face_id, &controls.placed);
                selections.0.remove(&face_id);
                holds.clear(&face_id);
                statics.0.remove(&face_id);
                compositions.0.remove(&face_id);
            }
            ViewEvent::Control(command) => match refuse_controls(&command) {
                Ok(()) => controls.commands.0.push(command),
                Err(error) => log::warn!("{error}"),
            },
            ViewEvent::CancelDrag => controls.drags.cancel_drag(),
            ViewEvent::PlaceFace { face_id, rect } => {
                placements.0.insert(face_id, rect);
            }
            ViewEvent::SetFaceView { face_id, view } => {
                views.0.insert(face_id, view);
            }
            ViewEvent::SetSelection { face_id, elements } => {
                if elements.is_empty() {
                    selections.0.remove(&face_id);
                } else {
                    selections
                        .0
                        .insert(face_id, elements.into_iter().map(Selection::of).collect());
                }
            }
            ViewEvent::Composed { face_id, contended } => {
                compositions.0.insert(face_id, contended);
            }
            ViewEvent::Hold { face_id, targets } => holds.hold(&face_id, targets),
            ViewEvent::Release { face_id, targets } => holds.release(&face_id, targets),
            ViewEvent::SetStaticFeature {
                face_id,
                element_id,
                feature,
                value,
            } => statics
                .0
                .entry(face_id)
                .or_default()
                .push((element_id, feature, value)),
        }
    }
}

/// Take down the faces under `face_id` that this drain of
/// [`apply_view_events`] spawned: none has drawn, and none has had its load
/// answered. How many it took down.
fn take_down_spawned(
    spawned: &mut Vec<(String, Entity, Entity, String, usize)>,
    face_id: &str,
    assets: &FaceAssets,
    slots: &mut Slots,
    commands: &mut Commands,
) -> std::ops::Range<usize> {
    let before = spawned.len();
    spawned.retain(|(id, entity, camera, asset_path, slot)| {
        if id != face_id {
            return true;
        }
        layer::retire(commands, *entity, *camera, assets, asset_path);
        slots.release(*slot);
        false
    });
    0..before - spawned.len()
}

/// On a face's scene root once its scene has spawned whole: an element whose
/// node is not there by then never will be.
#[derive(Component)]
struct SceneSpawned;

/// Marks the scene root a world instance spawned under ([`SceneSpawned`]).
fn mark_spawned(ready: On<bevy::world_serialization::WorldInstanceReady>, mut commands: Commands) {
    if let Ok(mut root) = commands.get_entity(ready.entity) {
        root.insert(SceneSpawned);
    }
}

/// Why a face's scene cannot be indexed: the RobotData elements whose nodes
/// its spawned scene does not have.
#[derive(Component)]
struct Unindexable(String);

/// Answer and take down each face whose scene failed to load, or spawned
/// without a node one of its elements names ([`Unindexable`]). It never
/// drew, and the face it was to replace — the newest one under its id whose
/// load was answered `Loaded` — is no longer superseded, so it draws on as
/// the id's face. With no face to replace, the id shows nothing, and the
/// goals waiting to be used through it go, as they do when it is unloaded:
/// no face will answer to it ([`name_control_views`]).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn fail_unloadable_scenes(
    faces: Query<(
        Entity,
        &EntityInstance,
        &Face,
        &LoadReport,
        Option<&Children>,
        Has<Superseded>,
        Option<&Unindexable>,
    )>,
    roots: Query<&WorldAssetRoot>,
    asset_server: Res<AssetServer>,
    assets: Res<FaceAssets>,
    mut slots: ResMut<Slots>,
    mut told: MessageWriter<FaceEvent>,
    mut commands: Commands,
    index: Res<InstanceIndex>,
    mut controls: ControlQueue,
) {
    for (entity, instance, face, report, children, _, unindexable) in &faces {
        if report.answer != Answer::Pending {
            continue;
        }
        let failed = unindexable.map(|why| why.0.clone()).or_else(|| {
            children.into_iter().flatten().find_map(|child| {
                let root = roots.get(*child).ok()?;
                match asset_server.load_state(&root.0) {
                    bevy::asset::LoadState::Failed(error) => Some(error.to_string()),
                    _ => None,
                }
            })
        });
        let Some(error) = failed else {
            continue;
        };
        log::warn!("face {}: its scene failed to load: {error}", instance.id);
        despawn_face(entity, instance, face, &assets, &mut slots, &mut commands);
        told.write(FaceEvent::LoadFailed {
            face_id: instance.id.clone(),
            error,
        });
        let previous = faces
            .iter_many(index.all(&instance.id))
            .flatten()
            // Only a face answered `Loaded` is ever superseded.
            .filter(|(_, _, _, _, _, superseded, _)| *superseded)
            .max_by_key(|(_, _, _, other_report, ..)| other_report.serial);
        match previous {
            Some((previous, ..)) => {
                commands.entity(previous).remove::<Superseded>();
            }
            None => controls
                .commands
                .forget_view(&instance.id, &controls.placed),
        }
    }
}

/// Tell [`FaceEvent::Ready`] for each face the shared layer makes ready, with
/// its word on whether the face was seen drawn. The shared layer makes each
/// instance ready once, and never one superseded meanwhile.
fn report_ready(
    mut ready: MessageReader<drawn::InstanceReady>,
    faces: Query<(), (With<LoadReport>, Without<Superseded>)>,
    mut told: MessageWriter<FaceEvent>,
) {
    for ready in ready.read() {
        if faces.contains(ready.instance) {
            told.write(FaceEvent::Ready {
                face_id: ready.id.clone(),
                drawn: ready.drawn,
            });
        }
    }
}

/// The order of a ready face's camera ([`EntityInstance::draw_order`]):
/// above the clear, by slot.
fn drawing_order(slot: usize) -> isize {
    slot as isize
}

/// The order of a face's camera until the face is ready: below the clear,
/// by slot.
fn warming_order(slot: usize) -> isize {
    CLEAR_ORDER - 1 - slot as isize
}

/// Keep the target's [`ClearCamera`], on the page's background: below every
/// ready face's camera, so a face's camera only draws its face over it and
/// the target shows the background wherever no face draws — all of it when
/// no face is placed on it — whichever faces come, go or leave the target.
/// Its write to the target replaces what is there, so what a camera ordered
/// below it draws — a face that is not ready yet ([`drawn`]) — never shows.
fn clear_target(
    options: Res<ViewOptions>,
    offscreen: Option<Res<OffscreenTarget>>,
    mut cameras: Query<&mut Camera, With<ClearCamera>>,
    mut commands: Commands,
) {
    let wanted = ClearColorConfig::Custom(options.background);
    let Ok(mut camera) = cameras.single_mut() else {
        commands.spawn((
            ClearCamera,
            Camera3d::default(),
            Camera {
                clear_color: wanted,
                order: CLEAR_ORDER,
                output_mode: CameraOutputMode::Write {
                    blend_state: Some(BlendState::REPLACE),
                    clear_color: ClearColorConfig::Default,
                },
                ..default()
            },
            match offscreen.as_deref() {
                Some(target) => RenderTarget::Image(target.0.clone().into()),
                None => RenderTarget::default(),
            },
            // It draws nothing: no entity is on a layer it renders.
            bevy::camera::visibility::RenderLayers::none(),
            Tonemapping::None,
            DebandDither::Disabled,
            Msaa::Sample4,
            bevy::light::cluster::ClusterConfig::Single,
        ));
        return;
    };
    if !matches!(camera.clear_color, ClearColorConfig::Custom(color) if color == options.background)
    {
        camera.clear_color = wanted;
    }
}

/// Point each face's camera at its placement: the part of its rectangle
/// inside the target, framed as the whole rectangle ([`placement`]); no
/// placement, the whole target; nothing to draw, the camera off — except
/// under the clear, where a face not ready yet draws on the whole target
/// instead, as it becomes ready by drawing ([`drawn`]).
fn place_cameras(
    placements: Res<Placements>,
    faces: Query<&EntityInstance>,
    mut cameras: Query<(&mut Camera, Has<drawn::Warming>), With<ViewOf>>,
) {
    for face in &faces {
        let Ok((mut camera, warming)) = cameras.get_mut(face.camera) else {
            continue;
        };
        let wanted = match placements.0.get(&face.id).copied().flatten() {
            None => Some((None, None)),
            // The target's size is known from the camera's first frame on;
            // until then a placed camera draws nothing rather than the whole
            // target.
            Some(rect) => camera
                .physical_target_size()
                .and_then(|target| placement(rect, target))
                .map(|(viewport, sub_view)| (Some(viewport), sub_view))
                .or_else(|| {
                    (warming && camera.physical_target_size().is_some()).then_some((None, None))
                }),
        };
        let active = wanted.is_some();
        if camera.is_active != active {
            camera.is_active = active;
        }
        let Some((viewport, sub_view)) = wanted else {
            continue;
        };
        let same = match (&camera.viewport, &viewport) {
            (None, None) => true,
            (Some(current), Some(wanted)) => {
                current.physical_position == wanted.min && current.physical_size == wanted.size()
            }
            _ => false,
        };
        if !same {
            camera.viewport = viewport.map(|rect| Viewport {
                physical_position: rect.min,
                physical_size: rect.size(),
                ..default()
            });
        }
        if camera.sub_camera_view != sub_view {
            camera.sub_camera_view = sub_view;
        }
    }
}

/// Where a face placed on `rect` draws on a target of size `target`
/// (physical pixels): the part of `rect` inside the target as the camera's
/// viewport, and — when that is not all of `rect` — the part of `rect`'s
/// framing it shows, as a sub-camera view of the whole rectangle, so the
/// face keeps the position and scale the whole rectangle gives it. `None`
/// when no part of `rect` is inside the target.
fn placement(rect: IRect, target: UVec2) -> Option<(URect, Option<SubCameraView>)> {
    let visible = rect.intersect(IRect::from_corners(IVec2::ZERO, target.as_ivec2()));
    if visible.is_empty() {
        return None;
    }
    let viewport = URect::from_corners(visible.min.as_uvec2(), visible.max.as_uvec2());
    let sub_view = (visible != rect).then(|| SubCameraView {
        full_size: rect.size().as_uvec2(),
        offset: (visible.min - rect.min).as_vec2(),
        size: visible.size().as_uvec2(),
    });
    Some((viewport, sub_view))
}

/// Keep each face's camera on its framing: the projection and the position
/// follow the face's view as it changes, and the projection fits the face to
/// its whole rectangle when the camera shows only part of it.
fn frame_cameras(
    views: Res<FaceViews>,
    options: Res<ViewOptions>,
    faces: Query<(&EntityInstance, &Face)>,
    mut cameras: Query<(&Camera, &mut Projection, &mut Transform), With<ViewOf>>,
) {
    for (instance, face) in &faces {
        let Ok((camera, mut projection, mut transform)) = cameras.get_mut(instance.camera) else {
            continue;
        };
        let framing = Framing::of(&instance.meta, &options, views.0.get(&instance.id));
        let slot = camera
            .sub_camera_view
            .map(|sub_view| sub_view.full_size.as_vec2());
        let current = match &*projection {
            Projection::Custom(custom) => custom
                .get::<FitProjection>()
                .map(|fit| (fit.bounds, fit.fit, fit.zoom, fit.slot)),
            _ => None,
        };
        if current != Some((framing.size, framing.fit, framing.zoom, slot)) {
            *projection = fit_projection(&framing, slot);
        }
        let position = slot_origin(face.slot) + framing.center.extend(CAMERA_HEIGHT);
        if transform.translation != position {
            transform.translation = position;
        }
    }
}

/// Keep each indexed face's materials on its tone mapping as its view
/// changes.
fn tone_faces(
    views: Res<FaceViews>,
    faces: Query<(&EntityInstance, &Face)>,
    mut surfaces: Query<(&MeshMaterial3d<StandardMaterial>, &mut Surface)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (instance, face) in &faces {
        let tone = views
            .0
            .get(&instance.id)
            .map(|view| view.tone_mapping)
            .unwrap_or_default();
        for mesh in &face.pose.surfaces {
            let Ok((handle, mut surface)) = surfaces.get_mut(*mesh) else {
                continue;
            };
            if surface.tone != tone {
                surface.tone = tone;
                if let Some(mut material) = materials.get_mut(&handle.0) {
                    surface.apply(&mut material);
                }
            }
        }
    }
}

/// Measure where each face's safe area lies ([`SafeAreas`]), on its whole
/// rectangle — the part of it outside the target included.
fn measure_safe_areas(
    views: Res<FaceViews>,
    options: Res<ViewOptions>,
    placements: Res<Placements>,
    faces: Query<&EntityInstance, Without<Superseded>>,
    cameras: Query<&Camera, With<ViewOf>>,
    mut areas: ResMut<SafeAreas>,
) {
    areas.0.clear();
    for face in &faces {
        let Ok(camera) = cameras.get(face.camera) else {
            continue;
        };
        let rect = match placements.0.get(&face.id).copied().flatten() {
            None => camera
                .logical_target_size()
                .map(|size| Rect::from_corners(Vec2::ZERO, size)),
            Some(rect) if rect.is_empty() => None,
            Some(rect) => camera.target_scaling_factor().map(|scale| {
                Rect::from_corners(rect.min.as_vec2() / scale, rect.max.as_vec2() / scale)
            }),
        };
        let Some(rect) = rect else {
            continue;
        };
        let framing = Framing::of(&face.meta, &options, views.0.get(&face.id));
        areas.0.insert(face.id.clone(), safe_area(&framing, rect));
    }
}

/// The part of a face's rectangle `rect` the framed bounds cover: centered,
/// as the camera is on them, and scaled as the projection scales them.
fn safe_area(framing: &Framing, rect: Rect) -> Rect {
    let size = rect.size();
    let extent = visible_extent(framing.size, framing.fit, framing.zoom, size.x, size.y);
    Rect::from_center_size(rect.center(), framing.size / extent * size)
}

/// Take a face down: its scene, its camera, its GLB, its slot.
fn despawn_face(
    entity: Entity,
    instance: &EntityInstance,
    face: &Face,
    assets: &FaceAssets,
    slots: &mut Slots,
    commands: &mut Commands,
) {
    layer::retire(
        commands,
        entity,
        instance.camera,
        assets,
        &instance.asset_path,
    );
    slots.release(face.slot);
}

/// Once a reloaded face is ready, the faces it supersedes go: the swap lands
/// in one frame, the new scene posed, shaded and drawn once already.
fn retire_superseded(
    faces: Query<(Entity, &EntityInstance, &Face, Has<Superseded>)>,
    index: Res<InstanceIndex>,
    assets: Res<FaceAssets>,
    mut slots: ResMut<Slots>,
    mut commands: Commands,
) {
    for (_, instance, _, superseded) in &faces {
        if superseded || !instance.ready {
            continue;
        }
        for (old, old_instance, old_face, old_superseded) in
            faces.iter_many(index.all(&instance.id)).flatten()
        {
            if old_superseded {
                despawn_face(
                    old,
                    old_instance,
                    old_face,
                    &assets,
                    &mut slots,
                    &mut commands,
                );
                log::info!(
                    "face {}: reloaded, slot {} retired",
                    instance.id,
                    old_face.slot
                );
            }
        }
    }
}

/// Name each face's camera for the goals used through the face
/// ([`ControlView`], by the face's id): the camera of the face its id
/// addresses — the one not [`Superseded`] — once that face's load is answered
/// `Loaded`, and no other camera.
///
/// The shared layer places a goal through the first camera answering to its
/// view, and forgets the goal when that camera goes. While a load into an id
/// is unanswered, it is not known which face the id will show after it: the
/// new one, or, if the load fails, the one before. So no camera answers to
/// the id meanwhile, and a goal sent then waits, as a control on a face
/// still loading does, and is used through the face showing once the load
/// is answered — never through the camera of a face about to be retired, or
/// of a load about to fail. A goal already placed through the face a reload
/// replaces goes with that face, as the controls on it do.
fn name_control_views(
    faces: Query<(&EntityInstance, &LoadReport, Has<Superseded>)>,
    cameras: Query<Option<&ControlView>>,
    mut commands: Commands,
) {
    for (instance, report, superseded) in &faces {
        let wanted = (!superseded && report.answer == Answer::Loaded).then_some(&instance.id);
        let Ok(named) = cameras.get(instance.camera) else {
            continue;
        };
        match (named, wanted) {
            (Some(named), Some(id)) if named.0 == *id => {}
            (None, None) => {}
            (_, Some(id)) => {
                commands
                    .entity(instance.camera)
                    .try_insert(ControlView(id.clone()));
            }
            (Some(_), None) => {
                commands.entity(instance.camera).try_remove::<ControlView>();
            }
        }
    }
}

/// The selection outline's look on a face: the authoring app's selection
/// red, nearly opaque, as a line with no fill.
const OUTLINE: OutlineView = OutlineView {
    colour: Color::srgba(1.0, 16.0 / 255.0, 16.0 / 255.0, 0.9),
    width: 3.0,
    fill: 0.0,
    samples: arora_visuals::outline::OutlineSamples::Full,
};

/// A face's camera: the fit over its framing, over its slot, drawing over
/// what the target holds ([`ClearCamera`] clears it), with the selection
/// outlined through it.
fn camera_for(framing: Framing, slot: usize, offscreen: Option<&OffscreenTarget>) -> impl Bundle {
    // Lighting is baked into the materials (see `ViewOptions::albedo_factor`);
    // no scene light is spawned.
    let projection = fit_projection(&framing, None);
    let transform =
        Transform::from_translation(slot_origin(slot) + framing.center.extend(CAMERA_HEIGHT))
            .looking_to(Vec3::NEG_Z, Vec3::Y);
    (
        Camera3d::default(),
        Camera {
            clear_color: ClearColorConfig::None,
            // Under the clear until the face is ready ([`drawn`]).
            order: warming_order(slot),
            // Over what the target holds, as Bevy writes every camera after
            // a target's first. Set here so that the output pipeline compiled
            // while the face draws under the clear, where its camera is the
            // target's first, is the one it uses once ready.
            output_mode: CameraOutputMode::Write {
                blend_state: Some(BlendState::ALPHA_BLENDING),
                clear_color: ClearColorConfig::Default,
            },
            ..default()
        },
        // The render target is its own component since Bevy 0.17.
        match offscreen {
            Some(target) => RenderTarget::Image(target.0.clone().into()),
            None => RenderTarget::default(),
        },
        projection,
        transform,
        Tonemapping::None,
        DebandDither::Disabled,
        Msaa::Sample4,
        // The faces are lit by the ambient term alone: no light to cluster,
        // so one cluster spares the per-frame cluster grid.
        bevy::light::cluster::ClusterConfig::Single,
        OUTLINE,
    )
}

/// How far in front of the faces' plane a camera stands, looking down −Z.
const CAMERA_HEIGHT: f32 = 100.0;

fn fit_projection(framing: &Framing, slot: Option<Vec2>) -> Projection {
    Projection::custom(FitProjection {
        bounds: framing.size,
        fit: framing.fit,
        zoom: framing.zoom,
        slot,
        ortho: OrthographicProjection::default_3d(),
    })
}

/// The view camera's projection: orthographic, showing the face's authored
/// bounds fitted to the viewport under a [`Fit`] policy, then magnified by a
/// per-axis zoom.
///
/// A custom projection rather than an [`OrthographicProjection`] scaling mode
/// because the zoom applies *after* the fit and per axis: the fit picks which
/// bounds axis spans the viewport from the unzoomed bounds, and no
/// [`ScalingMode`] takes a second, anisotropic factor on top of that choice.
/// Bevy hands a custom projection the viewport size through
/// [`CameraProjection::update`] whenever it would recompute a built-in one, so
/// the extent is right on the first frame, on every resize, and after a face
/// swap. The mesh pipeline files it as a nonstandard projection, which only
/// routes its depth↔view-z shader helpers through the general matrix path —
/// the same numbers for an orthographic matrix.
///
/// A camera showing part of its face's rectangle (a [`SubCameraView`], see
/// [`placement`]) fits the bounds to the whole rectangle, `slot`, rather than
/// to the viewport Bevy hands [`CameraProjection::update`], and its sub view
/// is that part of the whole rectangle's extent — per axis, so a stretch or
/// an anisotropic zoom crops as it frames.
#[derive(Debug, Clone)]
struct FitProjection {
    /// The authored rootBounds size (width, height), in world units.
    bounds: Vec2,
    fit: Fit,
    /// Magnification per axis, applied after the fit.
    zoom: Vec2,
    /// The size of the whole rectangle the face is framed on, when the
    /// camera's viewport is only part of it; any unit, as only its aspect
    /// counts.
    slot: Option<Vec2>,
    /// Holds the extent as a `Fixed` scaling mode and does the matrix work.
    ortho: OrthographicProjection,
}

impl CameraProjection for FitProjection {
    fn get_clip_from_view(&self) -> Mat4 {
        self.ortho.get_clip_from_view()
    }

    fn get_clip_from_view_for_sub(&self, sub_view: &SubCameraView) -> Mat4 {
        // `area` is the whole rectangle's extent, y up; the sub view is a
        // part of the whole rectangle, y down.
        let area = self.ortho.area;
        let scale = area.size() / sub_view.full_size.as_vec2();
        let left = area.min.x + sub_view.offset.x * scale.x;
        let top = area.max.y - sub_view.offset.y * scale.y;
        let size = sub_view.size.as_vec2() * scale;
        bevy::math::proj::orthographic(
            left,
            left + size.x,
            top - size.y,
            top,
            // Swapped, as Bevy's orthographic projection has them: reversed Z.
            self.ortho.far,
            self.ortho.near,
        )
    }

    fn update(&mut self, width: f32, height: f32) {
        let (width, height) = self.slot.map_or((width, height), |slot| (slot.x, slot.y));
        let extent = visible_extent(self.bounds, self.fit, self.zoom, width, height);
        self.ortho.scaling_mode = ScalingMode::Fixed {
            width: extent.x,
            height: extent.y,
        };
        self.ortho.update(width, height);
    }

    fn far(&self) -> f32 {
        self.ortho.far()
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        self.ortho.get_frustum_corners(z_near, z_far)
    }
}

/// The world-space extent a `width`×`height` viewport shows of a face whose
/// authored bounds are `bounds`: the bounds fitted to the viewport's aspect
/// under `fit`, divided by the per-axis `zoom` (a zoom above 1 magnifies).
///
/// Contain and cover repeat Bevy's `AutoMin` / `AutoMax` arithmetic operation
/// for operation, so the default view renders bit-identically to those modes
/// — the snapshot references were rendered with them.
fn visible_extent(bounds: Vec2, fit: Fit, zoom: Vec2, width: f32, height: f32) -> Vec2 {
    // The bounds' height spanning the viewport, or their width.
    let by_height = Vec2::new(width * bounds.y / height, bounds.y);
    let by_width = Vec2::new(bounds.x, height * bounds.x / width);
    let fitted = match fit {
        Fit::Contain => {
            if width * bounds.y > bounds.x * height {
                by_height
            } else {
                by_width
            }
        }
        Fit::Cover => {
            if width * bounds.y < bounds.x * height {
                by_height
            } else {
                by_width
            }
        }
        Fit::Stretch => bounds,
    };
    fitted / zoom
}

/// Joins each spawned GLB scene with its face's RobotData bindings: node
/// `Name` → entity, for material/morph features the mesh primitive child.
/// Also gives every mesh of the scene its own material (GLB materials can be
/// shared) under the web renderer's conventions — an element's mesh by the
/// element's material kind, any other by what three's glTF loader makes of
/// its material, so a GLB without RobotData (a plain Blender export) draws
/// under the same model — and an element converted from an ellipse or
/// rectangle whose node carries no mesh its unit mesh. Names are looked up
/// under the face's own root, so two faces with the same node names never
/// cross.
///
/// A face comes into view here, in the frame it is indexed: its scene spawns
/// after `Update`, so until the next frame's posing and toning it would draw
/// as the GLB holds it. Its camera draws it under the clear until it is
/// ready ([`drawn`]).
#[allow(clippy::too_many_arguments)]
fn index_faces(
    mut faces: Query<
        (
            Entity,
            &mut EntityInstance,
            &mut Face,
            Option<&mut LoadReport>,
        ),
        Without<layer::LayerFace>,
    >,
    options: Res<ViewOptions>,
    views: Res<FaceViews>,
    names: Query<&Name>,
    children: Query<&Children>,
    meshes: Query<(Entity, &MeshMaterial3d<StandardMaterial>), With<Mesh3d>>,
    morphs: Query<Entity, With<MorphWeights>>,
    mut transforms: Query<&mut Transform>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut mesh_assets: ResMut<Assets<Mesh>>,
    mut told: MessageWriter<FaceEvent>,
    mut commands: Commands,
    spawned_whole: Query<(), With<SceneSpawned>>,
) {
    for (root, mut instance, mut face, report) in &mut faces {
        if instance.bindings.indexed {
            continue;
        }
        // Wait until the scene has spawned under the face's scene root.
        let spawned = children
            .get(root)
            .is_ok_and(|kids| kids.iter().any(|kid| children.contains(kid)));
        if !spawned {
            continue;
        }
        // Wait until every element's node has spawned. Names can collide:
        // the world spawner's own root carries the glTF *scene's* name, which
        // exporters often also give a top-level *node* (Toasty's "Scene").
        // The element is always the innermost bearer, so on a collision keep
        // the deepest entity.
        let mut by_name: HashMap<String, (Entity, usize)> = HashMap::new();
        let mut stack = vec![(root, 0usize)];
        while let Some((entity, depth)) = stack.pop() {
            if let Ok(name) = names.get(entity) {
                let slot = by_name
                    .entry(name.as_str().to_string())
                    .or_insert((entity, depth));
                if depth > slot.1 {
                    *slot = (entity, depth);
                }
            }
            if let Ok(kids) = children.get(entity) {
                stack.extend(kids.iter().map(|kid| (kid, depth + 1)));
            }
        }
        let missing: Vec<&str> = instance
            .meta
            .elements
            .iter()
            .map(|e| e.node_name.as_str())
            .filter(|name| !by_name.contains_key(*name))
            .collect();
        if !missing.is_empty() {
            let whole = children
                .get(root)
                .is_ok_and(|kids| kids.iter().any(|kid| spawned_whole.contains(kid)));
            if whole {
                commands.entity(root).insert(Unindexable(format!(
                    "its scene has no node {} that its RobotData names",
                    missing.join(", ")
                )));
            }
            continue;
        }

        let tone = views
            .0
            .get(&instance.id)
            .map(|view| view.tone_mapping)
            .unwrap_or_default();
        // Give `mesh` a material of its own: `loaded` under the web's
        // conventions, shaded as `shading` ([`web_material`]).
        let compose = |commands: &mut Commands,
                       materials: &mut Assets<StandardMaterial>,
                       mesh: Entity,
                       loaded: StandardMaterial,
                       shading: Shading| {
            let factor = if shading == Shading::Basic {
                1.0
            } else {
                options.albedo_factor()
            };
            let (material, surface) = web_material(loaded, shading, factor, tone);
            commands
                .entity(mesh)
                .insert((MeshMaterial3d(materials.add(material)), surface));
        };
        let loaded = |handle: &Handle<StandardMaterial>, materials: &Assets<StandardMaterial>| {
            materials.get(handle).cloned().unwrap_or_default()
        };

        // Per element: the transform target is the named node entity; the
        // material/morph target is its own mesh, else its first mesh-bearing
        // descendant. Every primitive of its own mesh takes its shading.
        let mut mesh_of: HashMap<String, Entity> = HashMap::new();
        let mut shaded: HashSet<Entity> = HashSet::new();
        let mut morph_of: HashMap<String, Entity> = HashMap::new();
        let mut elements = HashMap::new();
        for element in &instance.meta.elements {
            let node = by_name[element.node_name.as_str()].0;
            let shading = Shading::of(element.material.as_deref());
            // The element's own mesh is the node's or its primitives (the
            // node's children); a deeper mesh is another element's.
            let own_meshes: Vec<Entity> = std::iter::once(node)
                .chain(children.get(node).into_iter().flat_map(|kids| kids.iter()))
                .filter(|entity| meshes.contains(*entity))
                .collect();
            let mut own_mesh = own_meshes.first().copied();
            match (own_mesh, element.primitive) {
                (None, Some(primitive)) => {
                    let mesh = commands
                        .spawn((
                            Mesh3d(mesh_assets.add(primitive_mesh(primitive.shape))),
                            ChildOf(node),
                        ))
                        .id();
                    let [r, g, b] = primitive.fill;
                    let fill = StandardMaterial {
                        base_color: Color::linear_rgba(r, g, b, primitive.opacity),
                        ..StandardMaterial::default()
                    };
                    compose(&mut commands, &mut materials, mesh, fill, shading);
                    shaded.insert(mesh);
                    if let Ok(mut transform) = transforms.get_mut(node) {
                        let [width, height] = primitive.size;
                        transform.scale = Vec3::new(width, height, 1.0);
                    }
                    own_mesh = Some(mesh);
                    mesh_of.insert(element.node_name.clone(), mesh);
                }
                (None, None) => {
                    let first = children
                        .iter_descendants(node)
                        .find_map(|descendant| meshes.get(descendant).ok());
                    if let Some((mesh, material)) = first {
                        let material = loaded(&material.0, &materials);
                        compose(&mut commands, &mut materials, mesh, material, shading);
                        shaded.insert(mesh);
                        mesh_of.insert(element.node_name.clone(), mesh);
                    }
                }
                (Some(first), _) => {
                    for mesh in own_meshes {
                        let Ok((_, material)) = meshes.get(mesh) else {
                            continue;
                        };
                        let material = loaded(&material.0, &materials);
                        compose(&mut commands, &mut materials, mesh, material, shading);
                        shaded.insert(mesh);
                    }
                    mesh_of.insert(element.node_name.clone(), first);
                }
            }
            for descendant in std::iter::once(node).chain(children.iter_descendants(node)) {
                if morphs.get(descendant).is_ok() {
                    morph_of.insert(element.node_name.clone(), descendant);
                    break;
                }
            }
            elements.insert(
                element.id.clone(),
                ElementTargets {
                    node,
                    mesh: own_mesh,
                    morph: morph_of.get(&element.node_name).copied(),
                },
            );
        }

        // Every other mesh of the scene, shaded as three's glTF loader makes
        // its material: a `MeshBasicMaterial` for `KHR_materials_unlit`
        // (which Bevy's loader reads as `unlit`), a `MeshStandardMaterial`
        // otherwise.
        for (mesh, material) in children
            .iter_descendants(root)
            .filter_map(|entity| meshes.get(entity).ok())
        {
            if shaded.contains(&mesh) {
                continue;
            }
            let material = loaded(&material.0, &materials);
            let shading = if material.unlit {
                Shading::Basic
            } else {
                Shading::Standard
            };
            compose(&mut commands, &mut materials, mesh, material, shading);
            shaded.insert(mesh);
        }

        let mut by_id = HashMap::new();
        for (
            id,
            Binding {
                node_names,
                feature,
                axis,
                ..
            },
        ) in &instance.meta.animatables
        {
            let bounds: Vec<SceneBinding> = node_names
                .iter()
                .filter_map(|node_name| {
                    let &(node, _) = by_name.get(node_name.as_str())?;
                    let element = instance
                        .meta
                        .elements
                        .iter()
                        .find(|e| &e.node_name == node_name);
                    let (entity, morph_index) =
                        match feature {
                            FeatureKind::Translation
                            | FeatureKind::Rotation
                            | FeatureKind::Scale => (node, None),
                            FeatureKind::Morph(target) => (
                                *morph_of.get(node_name)?,
                                Some(element.and_then(|e| {
                                    e.morph_targets.iter().position(|m| m == target)
                                })?),
                            ),
                            _ => (*mesh_of.get(node_name)?, None),
                        };
                    Some(SceneBinding {
                        entity,
                        feature: feature.clone(),
                        axis: *axis,
                        morph_index,
                    })
                })
                .collect();
            if !bounds.is_empty() {
                by_id.insert(id.clone(), bounds);
            }
        }

        log::info!(
            "face {}: scene indexed, {} bindings over {} elements",
            instance.id,
            by_id.len(),
            instance.meta.elements.len(),
        );
        face.pose = PoseState {
            contended: contended(&by_id),
            surfaces: shaded.into_iter().collect(),
            ..PoseState::default()
        };
        instance.bindings = SceneBindings {
            by_id,
            elements,
            indexed: true,
        };
        commands.entity(root).insert(Visibility::Inherited);
        commands.entity(instance.camera).insert(drawn::Warming);
        if let Some(mut report) = report.filter(|report| report.answer == Answer::Pending) {
            report.answer = Answer::Loaded;
            told.write(FaceEvent::Loaded {
                face_id: instance.id.clone(),
                elements: instance
                    .meta
                    .elements
                    .iter()
                    .map(|element| (element.id.clone(), element.name.clone()))
                    .collect(),
            });
        }
    }
}

/// `loaded` as the view draws it: double-sided, unlit, with the color the
/// web's ambient-only model composes for it ([`Surface`]) from what the
/// loader read — base color, metalness, emissive — and the surface that
/// recomposes it as the rig writes.
fn web_material(
    mut loaded: StandardMaterial,
    shading: Shading,
    factor: f32,
    tone: ToneMapping,
) -> (StandardMaterial, Surface) {
    loaded.double_sided = true;
    loaded.cull_mode = None;
    loaded.unlit = true;
    let surface = Surface::from_material(&loaded, factor, shading, tone);
    surface.apply(&mut loaded);
    (loaded, surface)
}

/// The unit mesh of a converted ellipse or rectangle, as the web renderer
/// generates it: a circle of radius 1 in 100 segments, a 1×1 plane, both in
/// the XY plane facing +Z.
fn primitive_mesh(shape: PrimitiveShape) -> Mesh {
    match shape {
        PrimitiveShape::Circle => Circle::new(1.0).mesh().resolution(100).build(),
        PrimitiveShape::Plane => Rectangle::new(1.0, 1.0).mesh().build(),
    }
}

type CompatibilityFaceFilter = (Without<Superseded>, Without<layer::LayerFace>);

/// Set the static features waiting for their face, once it is indexed.
fn apply_statics(
    mut pending: ResMut<PendingStatics>,
    mut faces: Query<(&EntityInstance, &mut Face), CompatibilityFaceFilter>,
    mut scene: SceneFeatures,
) {
    if pending.0.is_empty() {
        return;
    }
    for (instance, mut face) in &mut faces {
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
            let bound = SceneBinding {
                entity,
                feature: kind,
                axis,
                morph_index,
            };
            scene.land(&mut face.pose.eulers, &bound, decoded);
            face.pose.reland = true;
        }
    }
}

/// The animatables of `by_id` whose target — entity, feature, morph
/// target — another one lands on too, one of them binding it whole: per-axis
/// animatables alone each set their own component, so they do not contend.
fn contended(by_id: &HashMap<String, Vec<SceneBinding>>) -> HashSet<String> {
    let target = |bound: &SceneBinding| (bound.entity, bound.feature.clone(), bound.morph_index);
    // Per target: how many land on it, and whether one binds it whole.
    let mut sharing = HashMap::new();
    for bound in by_id.values().flatten() {
        let (count, whole) = sharing.entry(target(bound)).or_insert((0, false));
        *count += 1;
        *whole |= bound.axis.is_none();
    }
    by_id
        .iter()
        .filter(|(_, bounds)| {
            bounds
                .iter()
                .any(|bound| matches!(sharing[&target(bound)], (count, true) if count > 1))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Applies the pose of a plain-glTF compatibility face. RobotData faces
/// receive the same held-resolved values through the face layer's commands.
/// Transforms, material surfaces and morph influences follow the device except
/// what is held against the device ([`hold`]). A value the scene already
/// shows is left alone, so an unchanged transform, morph weight or surface
/// is not marked changed and what follows from it (transform propagation,
/// the morph weights' upload) is not done again.
fn apply_poses(
    mut faces: Query<(&EntityInstance, &mut Face), Without<layer::LayerFace>>,
    holds: Res<Holds>,
    mut scene: SceneFeatures,
) {
    for (instance, mut face) in &mut faces {
        if !instance.bindings.indexed {
            continue;
        }
        let face = &mut *face;
        let held = holds.of(&instance.id);
        let bindings = &instance.bindings;
        let pose = &mut face.pose;
        let reland = std::mem::take(&mut pose.reland);
        face.rig.visit_pose(|id, value| {
            // The rig keys its pose by bare animatable id.
            // Every place it lands takes the same feature and component:
            // the first stands for them in decoding and holding.
            let Some(bounds) = bindings.by_id.get(id) else {
                return;
            };
            let Some(bound) = bounds.first() else {
                return;
            };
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
                scene.land(&mut pose.eulers, bound, decoded);
            }
            match pose.shown.get_mut(id) {
                Some(shown) => *shown = decoded,
                None => {
                    pose.shown.insert(id.to_string(), decoded);
                }
            }
        });
    }
}

/// `value` read as what `feature` takes — or, for a per-axis binding, its
/// `axis` component takes: a scalar; `None` when it is no such value.
fn decode(feature: &FeatureKind, axis: Option<usize>, value: &Value) -> Option<Decoded> {
    if axis.is_some() {
        return as_f32(value).map(Decoded::Scalar);
    }
    match feature {
        FeatureKind::Translation | FeatureKind::Rotation => as_xyz(value).map(Decoded::Triple),
        FeatureKind::Scale => as_xyz(value)
            .map(Decoded::Triple)
            .or_else(|| as_f32(value).map(Decoded::Scalar)),
        // Graph color components are linear working-space floats (three's
        // `Color.setRGB` semantics), not sRGB.
        FeatureKind::Color | FeatureKind::Emissive | FeatureKind::Specular => {
            as_rgb(value).map(Decoded::Triple)
        }
        FeatureKind::Opacity
        | FeatureKind::Metalness
        | FeatureKind::Roughness
        | FeatureKind::EmissiveIntensity
        | FeatureKind::Shininess
        | FeatureKind::Morph(_) => as_f32(value).map(Decoded::Scalar),
    }
}

/// The scene state the features land on: node transforms, mesh surfaces
/// (and the materials they compose), morph weights.
#[derive(SystemParam)]
struct SceneFeatures<'w, 's> {
    transforms: Query<'w, 's, &'static mut Transform>,
    surfaces: Query<
        'w,
        's,
        (
            &'static MeshMaterial3d<StandardMaterial>,
            &'static mut Surface,
        ),
    >,
    morph_weights: Query<'w, 's, &'static mut MorphWeights>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
}

impl SceneFeatures<'_, '_> {
    /// Land `value` where `bound` says. A per-axis value replaces its
    /// component of the triple the scene shows now — a translation, a scale,
    /// a colour — and the triple is applied, so the other components stay
    /// wherever the last writer of any kind left them (a drag, an
    /// animation, another rig output). A rotation goes through `eulers`,
    /// whole or per axis, so a per-axis rotation write keeps the angles last
    /// written while the node still holds what they produced, and otherwise
    /// starts from the rotation another writer left ([`EulerWrites`]).
    fn land(&mut self, eulers: &mut EulerWrites, bound: &SceneBinding, value: Decoded) {
        match (bound.axis, value) {
            (Some(axis), Decoded::Scalar(component)) if bound.feature == FeatureKind::Rotation => {
                if let Ok(mut transform) = self.transforms.get_mut(bound.entity) {
                    eulers.write_axis(bound.entity, &mut transform.rotation, axis, component);
                }
            }
            (Some(axis), Decoded::Scalar(component)) => {
                let Some(Decoded::Triple(mut triple)) =
                    self.read(eulers, bound.entity, &bound.feature, None)
                else {
                    return;
                };
                triple[axis] = component;
                let triple = Decoded::Triple(triple);
                self.apply(eulers, bound.entity, &bound.feature, None, triple);
            }
            (Some(_), Decoded::Triple(_)) => {}
            (None, value) => {
                self.apply(
                    eulers,
                    bound.entity,
                    &bound.feature,
                    bound.morph_index,
                    value,
                );
            }
        }
    }

    /// Set `feature` of `entity` to `value`; a value of the wrong shape for
    /// the feature changes nothing. A rotation is written through `eulers`.
    fn apply(
        &mut self,
        eulers: &mut EulerWrites,
        entity: Entity,
        feature: &FeatureKind,
        morph_index: Option<usize>,
        value: Decoded,
    ) {
        use Decoded::{Scalar, Triple};
        match (feature, value) {
            (FeatureKind::Translation, Triple(v)) => {
                if let Ok(mut transform) = self.transforms.get_mut(entity) {
                    transform.translation = Vec3::from_array(v);
                }
            }
            (FeatureKind::Rotation, Triple(v)) => {
                if let Ok(mut transform) = self.transforms.get_mut(entity) {
                    eulers.write(entity, &mut transform.rotation, v);
                }
            }
            (FeatureKind::Scale, Triple(v)) => {
                if let Ok(mut transform) = self.transforms.get_mut(entity) {
                    transform.scale = Vec3::from_array(v);
                }
            }
            (FeatureKind::Scale, Scalar(s)) => {
                if let Ok(mut transform) = self.transforms.get_mut(entity) {
                    transform.scale = Vec3::splat(s);
                }
            }
            // A material feature lands on the mesh's surface, and the surface
            // recomposes the material's color.
            (FeatureKind::Color, Triple(rgb)) => self.edit_surface(entity, |s| s.base = rgb),
            (FeatureKind::Opacity, Scalar(o)) => self.edit_surface(entity, |s| s.opacity = o),
            (FeatureKind::Metalness, Scalar(m)) => self.edit_surface(entity, |s| s.metalness = m),
            (FeatureKind::Emissive, Triple(rgb)) => self.edit_surface(entity, |s| s.emissive = rgb),
            (FeatureKind::EmissiveIntensity, Scalar(i)) => {
                self.edit_surface(entity, |s| s.emissive_intensity = i)
            }
            // No direct light and no environment map: roughness, shininess
            // and specular have nothing to shape.
            (FeatureKind::Roughness | FeatureKind::Shininess | FeatureKind::Specular, _) => {}
            (FeatureKind::Morph(_), Scalar(w)) => {
                if let (Ok(mut weights), Some(i)) =
                    (self.morph_weights.get_mut(entity), morph_index)
                {
                    if let Some(slot) = weights.weights_mut().get_mut(i) {
                        *slot = w;
                    }
                }
            }
            _ => {}
        }
    }

    /// Edit `entity`'s surface and recompose its material when the edit
    /// changed it.
    fn edit_surface(&mut self, entity: Entity, edit: impl FnOnce(&mut Surface)) {
        let Ok((handle, mut surface)) = self.surfaces.get_mut(entity) else {
            return;
        };
        let mut edited = surface.clone();
        edit(&mut edited);
        if edited != *surface {
            if let Some(mut material) = self.materials.get_mut(&handle.0) {
                edited.apply(&mut material);
            }
            *surface = edited;
        }
    }

    /// What `feature` of `entity` currently shows: for a rotation, the euler
    /// angles `eulers` says the node shows ([`EulerWrites::angles`]).
    fn read(
        &self,
        eulers: &EulerWrites,
        entity: Entity,
        feature: &FeatureKind,
        morph_index: Option<usize>,
    ) -> Option<Decoded> {
        let transform = || self.transforms.get(entity).ok();
        let surface = || self.surfaces.get(entity).ok().map(|(_, surface)| surface);
        Some(match feature {
            FeatureKind::Translation => Decoded::Triple(transform()?.translation.to_array()),
            FeatureKind::Rotation => Decoded::Triple(eulers.angles(entity, transform()?.rotation)),
            FeatureKind::Scale => Decoded::Triple(transform()?.scale.to_array()),
            FeatureKind::Color => Decoded::Triple(surface()?.base),
            FeatureKind::Emissive => Decoded::Triple(surface()?.emissive),
            FeatureKind::Opacity => Decoded::Scalar(surface()?.opacity),
            FeatureKind::Metalness => Decoded::Scalar(surface()?.metalness),
            FeatureKind::EmissiveIntensity => Decoded::Scalar(surface()?.emissive_intensity),
            FeatureKind::Roughness | FeatureKind::Shininess | FeatureKind::Specular => return None,
            FeatureKind::Morph(_) => Decoded::Scalar(
                *self
                    .morph_weights
                    .get(entity)
                    .ok()?
                    .weights()
                    .get(morph_index?)?,
            ),
        })
    }
}

fn as_f32(value: &Value) -> Option<f32> {
    as_float(value).or_else(|| as_bool(value).map(|b| if b { 1.0 } else { 0.0 }))
}

fn as_xyz(value: &Value) -> Option<[f32; 3]> {
    as_vec3(value)
        .or_else(|| as_vector(value).and_then(|v| (v.len() >= 3).then(|| [v[0], v[1], v[2]])))
}

fn as_rgb(value: &Value) -> Option<[f32; 3]> {
    as_color_rgba(value)
        .map(|c| [c[0], c[1], c[2]])
        .or_else(|| as_xyz(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arora_visuals::control::ControlSystems;
    use arora_visuals::euler::{angles_zyx, rotation_zyx};

    const BOUNDS: Vec2 = Vec2::new(4.0, 2.0);
    const NO_ZOOM: Vec2 = Vec2::ONE;

    fn rgb(color: Color) -> [f32; 3] {
        let lin = color.to_linear();
        [lin.red, lin.green, lin.blue]
    }

    fn standard(base: [f32; 3], metalness: f32, emissive: [f32; 3]) -> Surface {
        Surface {
            base,
            opacity: 1.0,
            metalness,
            emissive,
            emissive_intensity: 1.0,
            factor: 0.5,
            shading: Shading::Standard,
            tone: ToneMapping::None,
        }
    }

    /// The web's ambient-only result for a standard material: a metal has
    /// no diffuse and nothing to reflect, so a white metallic plate is black;
    /// an emissive feature shows its emissive color on a black base; and a
    /// plain colored material is its base scaled by the ambient factor — the
    /// faces authored on `color` alone render as before.
    #[test]
    fn a_surface_composes_the_webs_ambient_only_color() {
        let black = [0.0, 0.0, 0.0];
        assert_eq!(rgb(standard([1.0, 1.0, 1.0], 1.0, black).color()), black);
        let olive = [0.308, 0.332, 0.0];
        assert_eq!(rgb(standard(black, 1.0, olive).color()), olive);
        let mut dim = standard(black, 1.0, olive);
        dim.emissive_intensity = 0.5;
        assert_eq!(rgb(dim.color()), [0.154, 0.166, 0.0]);
        assert_eq!(
            rgb(standard([0.2, 0.4, 0.8], 0.0, black).color()),
            [0.1, 0.2, 0.4]
        );
        // Half metallic: half the diffuse, plus the emissive.
        assert_eq!(
            rgb(standard([1.0, 1.0, 1.0], 0.5, [0.0, 0.0, 0.25]).color()),
            [0.25, 0.25, 0.5]
        );
    }

    /// A `basic` material is its base color, whatever the other inputs say.
    #[test]
    fn a_basic_surface_is_its_base_color() {
        let mut surface = standard([0.2, 0.4, 0.8], 1.0, [1.0, 1.0, 1.0]);
        surface.shading = Shading::Basic;
        surface.factor = 1.0;
        assert_eq!(rgb(surface.color()), [0.2, 0.4, 0.8]);
        surface.opacity = 0.5;
        assert_eq!(surface.color().alpha(), 0.5);
    }

    /// The surface reads the GLB material as the loader delivered it, so a
    /// look authored into the material holds before the rig writes anything.
    #[test]
    fn a_surface_starts_from_the_loaded_material() {
        let material = StandardMaterial {
            base_color: Color::linear_rgb(1.0, 1.0, 1.0),
            metallic: 1.0,
            emissive: LinearRgba::rgb(0.3, 0.3, 0.0),
            ..StandardMaterial::default()
        };
        let surface = Surface::from_material(&material, 0.5, Shading::Standard, ToneMapping::None);
        assert_eq!(surface.metalness, 1.0);
        assert_eq!(surface.emissive, [0.3, 0.3, 0.0]);
        assert_eq!(rgb(surface.color()), [0.3, 0.3, 0.0]);
    }

    /// A `phong` or `lambert` material has no metalness: under the ambient
    /// light it is its diffuse term plus its emissive, whatever metallic
    /// factor its GLB material carries (three's exporter writes 0.5 for
    /// both); the kinds read from RobotData's `material`.
    #[test]
    fn a_diffuse_surface_ignores_metalness() {
        let mut surface = standard([0.2, 0.4, 0.8], 0.5, [0.0, 0.0, 0.25]);
        surface.shading = Shading::Diffuse;
        assert_eq!(rgb(surface.color()), [0.1, 0.2, 0.65]);
        assert_eq!(Shading::of(Some("phong")), Shading::Diffuse);
        assert_eq!(Shading::of(Some("lambert")), Shading::Diffuse);
        assert_eq!(Shading::of(Some("basic")), Shading::Basic);
        assert_eq!(Shading::of(Some("standard")), Shading::Standard);
        assert_eq!(Shading::of(None), Shading::Standard);
    }

    /// A face's tone mapping goes over the composed color, not the inputs.
    #[test]
    fn a_surface_is_tone_mapped_after_composition() {
        let mut surface = standard([0.2, 0.4, 0.8], 0.0, [0.0, 0.0, 0.0]);
        surface.tone = ToneMapping::Aces;
        assert_eq!(
            rgb(surface.color()),
            ToneMapping::Aces.apply([0.1, 0.2, 0.4])
        );
    }

    fn framing(fit: Fit, zoom: Vec2) -> Framing {
        Framing {
            center: Vec2::new(1.0, -1.0),
            size: BOUNDS,
            fit,
            zoom,
        }
    }

    /// The safe area is the framed bounds where the camera draws them:
    /// centered on the face's rectangle, the size the fit gives them, and
    /// past the rectangle when a zoom crops them.
    #[test]
    fn the_safe_area_is_the_bounds_as_drawn() {
        let viewport = Rect::new(10.0, 20.0, 810.0, 220.0);
        // Contain on 800×200 shows 8×2: the 4×2 bounds cover half the width.
        assert_eq!(
            safe_area(&framing(Fit::Contain, NO_ZOOM), viewport),
            Rect::new(210.0, 20.0, 610.0, 220.0)
        );
        // Cover shows 4×1: the bounds span the width and twice the height.
        assert_eq!(
            safe_area(&framing(Fit::Cover, NO_ZOOM), viewport),
            Rect::new(10.0, -80.0, 810.0, 320.0)
        );
        assert_eq!(
            safe_area(&framing(Fit::Contain, Vec2::splat(2.0)), viewport),
            Rect::new(10.0, -80.0, 810.0, 320.0)
        );
        assert_eq!(
            safe_area(&framing(Fit::Stretch, NO_ZOOM), viewport),
            viewport
        );
    }

    /// A face's view overrides the page's framing field by field, and its
    /// bounds the authored ones.
    #[test]
    fn a_face_view_overrides_the_page_field_by_field() {
        let options = ViewOptions {
            background: Color::NONE,
            fit: Fit::Cover,
            zoom: Vec2::splat(3.0),
            ambient: 1.0,
            unlit: false,
        };
        let meta = FaceMeta {
            asset: meta::AssetMeta {
                root_bounds: Some((1.0, 2.0, 3.0, 4.0)),
                ..Default::default()
            },
            ..FaceMeta::default()
        };
        let page = Framing::of(&meta, &options, None);
        assert_eq!(page.center, Vec2::new(1.0, 2.0));
        assert_eq!(page.size, Vec2::new(3.0, 4.0));
        assert_eq!((page.fit, page.zoom), (Fit::Cover, Vec2::splat(3.0)));
        let view = FaceView {
            bounds: Some((0.0, 0.0, 10.0, 8.0)),
            zoom: Some(Vec2::ONE),
            ..FaceView::default()
        };
        let own = Framing::of(&meta, &options, Some(&view));
        assert_eq!(own.center, Vec2::ZERO);
        assert_eq!(own.size, Vec2::new(10.0, 8.0));
        assert_eq!((own.fit, own.zoom), (Fit::Cover, Vec2::ONE));
    }

    /// A feature takes the value shapes it can show, and nothing else.
    #[test]
    fn a_value_decodes_to_what_its_feature_takes() {
        let vec3 = vizij_api_core::value::vec3([1.0, 2.0, 3.0]);
        let float = vizij_api_core::value::float(0.5);
        assert_eq!(
            decode(&FeatureKind::Translation, None, &vec3),
            Some(Decoded::Triple([1.0, 2.0, 3.0]))
        );
        assert_eq!(decode(&FeatureKind::Translation, None, &float), None);
        assert_eq!(
            decode(&FeatureKind::Scale, None, &float),
            Some(Decoded::Scalar(0.5))
        );
        assert_eq!(
            decode(&FeatureKind::Morph("open".into()), None, &float),
            Some(Decoded::Scalar(0.5))
        );
        assert_eq!(
            decode(&FeatureKind::Color, None, &vec3),
            Some(Decoded::Triple([1.0, 2.0, 3.0]))
        );
        // A per-axis binding takes its component alone.
        assert_eq!(
            decode(&FeatureKind::Translation, Some(0), &float),
            Some(Decoded::Scalar(0.5))
        );
        assert_eq!(decode(&FeatureKind::Translation, Some(0), &vec3), None);
    }

    /// A node standing at `(1, 2, 3)` unturned, and the per-axis binding of
    /// one component of one of its features.
    fn node_with_axes() -> (World, impl Fn(FeatureKind, usize) -> SceneBinding) {
        let mut world = World::new();
        world.init_resource::<Assets<StandardMaterial>>();
        let node = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
        let axis = move |feature: FeatureKind, axis: usize| SceneBinding {
            entity: node,
            feature,
            axis: Some(axis),
            morph_index: None,
        };
        (world, axis)
    }

    /// Land `writes` on `world`'s scene through `eulers`, and hand back what
    /// `eulers` remembers after them.
    fn land(
        world: &mut World,
        eulers: EulerWrites,
        writes: Vec<(SceneBinding, Decoded)>,
    ) -> EulerWrites {
        use bevy::ecs::system::RunSystemOnce;

        world
            .run_system_once(move |mut scene: SceneFeatures| {
                let mut eulers = eulers.clone();
                for (bound, value) in &writes {
                    scene.land(&mut eulers, bound, *value);
                }
                eulers
            })
            .expect("runs")
    }

    /// What `bound`'s feature shows, read as a held component reads it.
    fn shown(world: &mut World, eulers: EulerWrites, bound: SceneBinding) -> Option<Decoded> {
        use bevy::ecs::system::RunSystemOnce;

        world
            .run_system_once(move |scene: SceneFeatures| {
                scene.read(&eulers, bound.entity, &bound.feature, None)
            })
            .expect("runs")
    }

    /// Per-axis writes assemble the feature's triple, each replacing its
    /// own component of what the scene showed: a node's translation moves
    /// one axis at a time, and its rotation keeps the euler angles it was
    /// given — a pitch past ±π/2 included, which a rotation read back off
    /// the quaternion would not return. Read back, as a held component is,
    /// the rotation shows the angles written.
    #[test]
    fn per_axis_writes_assemble_the_feature() {
        let (mut world, axis) = node_with_axes();
        let eulers = land(
            &mut world,
            EulerWrites::default(),
            vec![
                (axis(FeatureKind::Translation, 1), Decoded::Scalar(5.0)),
                (axis(FeatureKind::Rotation, 1), Decoded::Scalar(2.0)),
                (axis(FeatureKind::Rotation, 0), Decoded::Scalar(0.1)),
            ],
        );
        let node = axis(FeatureKind::Rotation, 0).entity;
        let transform = world.get::<Transform>(node).expect("a transform");
        assert_eq!(transform.translation, Vec3::new(1.0, 5.0, 3.0));
        assert_eq!(transform.rotation, rotation_zyx([0.1, 2.0, 0.0]));
        assert_eq!(
            shown(&mut world, eulers, axis(FeatureKind::Rotation, 0)),
            Some(Decoded::Triple([0.1, 2.0, 0.0])),
            "a held component keeps the angle written"
        );
    }

    /// A whole rotation is remembered as the angles it was given, so a
    /// per-axis write after it keeps a pitch past ±π/2.
    #[test]
    fn a_per_axis_write_after_a_whole_rotation_keeps_its_angles() {
        let (mut world, axis) = node_with_axes();
        let whole = SceneBinding {
            axis: None,
            ..axis(FeatureKind::Rotation, 0)
        };
        let node = whole.entity;
        land(
            &mut world,
            EulerWrites::default(),
            vec![
                (whole, Decoded::Triple([0.2, 2.0, -0.4])),
                (axis(FeatureKind::Rotation, 2), Decoded::Scalar(0.6)),
            ],
        );
        let transform = world.get::<Transform>(node).expect("a transform");
        assert_eq!(transform.rotation, rotation_zyx([0.2, 2.0, 0.6]));
    }

    /// A per-axis write starts from what the scene shows: after another
    /// writer moved the node — a drag, an animation — the other components
    /// stay where that writer left them, rather than going back to what an
    /// earlier per-axis write saw. A rotation included: the angles last
    /// written stand only while the node holds the rotation they made.
    #[test]
    fn a_per_axis_write_keeps_what_another_writer_left() {
        let (mut world, axis) = node_with_axes();
        let eulers = land(
            &mut world,
            EulerWrites::default(),
            vec![
                (axis(FeatureKind::Translation, 0), Decoded::Scalar(5.0)),
                (axis(FeatureKind::Scale, 0), Decoded::Scalar(2.0)),
                (axis(FeatureKind::Rotation, 1), Decoded::Scalar(2.0)),
            ],
        );
        let node = axis(FeatureKind::Translation, 0).entity;
        let turned = {
            let mut transform = world.get_mut::<Transform>(node).expect("a transform");
            transform.translation = Vec3::new(10.0, 20.0, 30.0);
            transform.scale = Vec3::new(4.0, 5.0, 6.0);
            transform.rotation = Quat::from_rotation_z(0.7) * transform.rotation;
            transform.rotation
        };
        land(
            &mut world,
            eulers,
            vec![
                (axis(FeatureKind::Translation, 0), Decoded::Scalar(7.0)),
                (axis(FeatureKind::Scale, 0), Decoded::Scalar(3.0)),
                (axis(FeatureKind::Rotation, 0), Decoded::Scalar(0.1)),
            ],
        );
        let transform = world.get::<Transform>(node).expect("a transform");
        assert_eq!(transform.translation, Vec3::new(7.0, 20.0, 30.0));
        assert_eq!(transform.scale, Vec3::new(3.0, 5.0, 6.0));
        let mut expected = angles_zyx(turned);
        expected[0] = 0.1;
        assert_eq!(
            transform.rotation,
            rotation_zyx(expected),
            "the turn another writer made is kept"
        );
    }

    /// Once a reloaded face is ready, the face it supersedes under the same
    /// id goes, and a superseded face under another id stays.
    #[test]
    fn a_ready_reload_retires_the_face_it_supersedes() {
        use bevy::ecs::system::RunSystemOnce;

        let mut app = App::new();
        let assets = FaceAssets::register(&mut app);
        app.init_resource::<Slots>();
        let world = app.world_mut();
        let face = |world: &mut World, id: &str, ready: bool, superseded: bool| {
            let camera = world.spawn_empty().id();
            let mut spawned = world.spawn((
                EntityInstance {
                    id: id.into(),
                    asset_path: assets.push(id, Vec::new()),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings::default(),
                    camera,
                    draw_order: drawing_order(0),
                    ready,
                },
                Face {
                    bundle: Default::default(),
                    rig: vizij_arora_hal::RigHal::new(),
                    slot: 0,
                    pose: PoseState::default(),
                },
            ));
            if superseded {
                spawned.insert(Superseded);
            }
            spawned.id()
        };
        let old = face(world, "a", true, true);
        let new = face(world, "a", true, false);
        let other = face(world, "b", true, true);
        world.run_system_once(retire_superseded).expect("runs");
        assert!(world.get_entity(old).is_err(), "the superseded face went");
        assert!(world.get_entity(new).is_ok());
        assert!(world.get_entity(other).is_ok(), "another id's face stays");
    }

    /// A pose value the scene already shows is not landed again: the
    /// transform it drives is not marked changed. A changed value lands, and
    /// so does the whole pose on the frame after a static feature landed.
    #[test]
    fn an_unchanged_pose_value_leaves_its_target_alone() {
        use bevy::ecs::system::RunSystemOnce;
        use vizij_api_core::value::vec3;

        let mut world = World::new();
        world.init_resource::<Assets<StandardMaterial>>();
        world.init_resource::<Holds>();
        let node = world.spawn(Transform::default()).id();
        let id = "eye".to_string();
        let rig = vizij_arora_hal::RigHal::new();
        let drive = |value: [f32; 3]| {
            arora_hal::Hal::try_send(
                &rig,
                &arora_types::data::StateChange::set(id.as_str(), vec3(value)),
            )
        };
        let bound = SceneBinding {
            entity: node,
            feature: FeatureKind::Translation,
            axis: None,
            morph_index: None,
        };
        let face = world
            .spawn((
                EntityInstance {
                    id: "face".into(),
                    asset_path: String::new(),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings {
                        by_id: HashMap::from([(id.clone(), vec![bound])]),
                        indexed: true,
                        ..Default::default()
                    },
                    camera: Entity::PLACEHOLDER,
                    draw_order: drawing_order(0),
                    ready: true,
                },
                Face {
                    bundle: Default::default(),
                    rig: rig.clone(),
                    slot: 0,
                    pose: PoseState::default(),
                },
            ))
            .id();
        let frame = |world: &mut World| {
            world.increment_change_tick();
            world.run_system_once(apply_poses).expect("runs");
            let changed = world
                .entity(node)
                .get_change_ticks::<Transform>()
                .unwrap()
                .changed;
            (world.get::<Transform>(node).unwrap().translation, changed)
        };

        drive([1.0, 2.0, 3.0]);
        let (shown, first) = frame(&mut world);
        assert_eq!(shown, Vec3::new(1.0, 2.0, 3.0));
        let (_, unchanged) = frame(&mut world);
        assert_eq!(unchanged, first, "an unchanged value lands nothing");

        drive([4.0, 5.0, 6.0]);
        let (shown, moved) = frame(&mut world);
        assert_eq!(shown, Vec3::new(4.0, 5.0, 6.0));
        assert_ne!(moved, first);

        // A static feature lands over the pose: the next frame lands the
        // pose again, unchanged as it is.
        world.get_mut::<Transform>(node).unwrap().translation = Vec3::ZERO;
        world.get_mut::<Face>(face).unwrap().pose.reland = true;
        let (shown, _) = frame(&mut world);
        assert_eq!(shown, Vec3::new(4.0, 5.0, 6.0));
    }

    /// An animatable bound to several elements — shapes sharing a material
    /// share its colour — lands its value on every one of them.
    #[test]
    fn an_animatable_lands_on_every_element_it_binds() {
        use bevy::ecs::system::RunSystemOnce;
        use vizij_api_core::value::vec3;

        let mut world = World::new();
        world.init_resource::<Assets<StandardMaterial>>();
        world.init_resource::<Holds>();
        let nodes = [
            world.spawn(Transform::default()).id(),
            world.spawn(Transform::default()).id(),
        ];
        let id = "lids".to_string();
        let rig = vizij_arora_hal::RigHal::new();
        let bound = |entity| SceneBinding {
            entity,
            feature: FeatureKind::Translation,
            axis: None,
            morph_index: None,
        };
        world.spawn((
            EntityInstance {
                id: "face".into(),
                asset_path: String::new(),
                meta: AssetMeta::default(),
                bindings: SceneBindings {
                    by_id: HashMap::from([(id.clone(), nodes.map(bound).to_vec())]),
                    indexed: true,
                    ..Default::default()
                },
                camera: Entity::PLACEHOLDER,
                draw_order: drawing_order(0),
                ready: true,
            },
            Face {
                bundle: Default::default(),
                rig: rig.clone(),
                slot: 0,
                pose: PoseState::default(),
            },
        ));

        let drive = |value: [f32; 3]| {
            arora_hal::Hal::try_send(
                &rig,
                &arora_types::data::StateChange::set(id.as_str(), vec3(value)),
            )
        };
        drive([1.0, 2.0, 3.0]);
        world.run_system_once(apply_poses).expect("runs");
        for node in nodes {
            assert_eq!(
                world.get::<Transform>(node).unwrap().translation,
                Vec3::new(1.0, 2.0, 3.0)
            );
        }
    }

    /// Animatables contend for a target when one of them binds it whole;
    /// per-axis animatables alone each own their component.
    #[test]
    fn a_whole_binding_contends_with_whatever_shares_its_target() {
        let mut world = World::new();
        let (a, b) = (world.spawn_empty().id(), world.spawn_empty().id());
        let bound = |entity, axis| SceneBinding {
            entity,
            feature: FeatureKind::Translation,
            axis,
            morph_index: None,
        };
        let ids: Vec<String> = (0..5).map(|i| format!("animatable{i}")).collect();
        let by_id = HashMap::from([
            (ids[0].clone(), vec![bound(a, Some(0))]),
            (ids[1].clone(), vec![bound(a, Some(1))]),
            (ids[2].clone(), vec![bound(b, None)]),
            (ids[3].clone(), vec![bound(b, Some(2))]),
            (ids[4].clone(), vec![bound(a, Some(2))]),
        ]);
        assert_eq!(
            contended(&by_id),
            HashSet::from([ids[2].clone(), ids[3].clone()])
        );
    }

    #[test]
    fn contain_letterboxes_the_viewports_excess_axis() {
        // Wider than the bounds: their height spans, the width shows margins.
        assert_eq!(
            visible_extent(BOUNDS, Fit::Contain, NO_ZOOM, 800.0, 200.0),
            Vec2::new(8.0, 2.0)
        );
        // Taller: their width spans.
        assert_eq!(
            visible_extent(BOUNDS, Fit::Contain, NO_ZOOM, 400.0, 400.0),
            Vec2::new(4.0, 4.0)
        );
    }

    #[test]
    fn cover_crops_the_viewports_excess_axis() {
        assert_eq!(
            visible_extent(BOUNDS, Fit::Cover, NO_ZOOM, 800.0, 200.0),
            Vec2::new(4.0, 1.0)
        );
        assert_eq!(
            visible_extent(BOUNDS, Fit::Cover, NO_ZOOM, 400.0, 400.0),
            Vec2::new(2.0, 2.0)
        );
    }

    #[test]
    fn stretch_shows_exactly_the_bounds_whatever_the_viewport() {
        for (width, height) in [(800.0, 200.0), (400.0, 400.0), (100.0, 900.0)] {
            assert_eq!(
                visible_extent(BOUNDS, Fit::Stretch, NO_ZOOM, width, height),
                BOUNDS
            );
        }
    }

    #[test]
    fn zoom_magnifies_after_the_fit_per_axis() {
        // Contain on the wide viewport shows 8×2; ×2 wide and ×½ tall.
        assert_eq!(
            visible_extent(BOUNDS, Fit::Contain, Vec2::new(2.0, 0.5), 800.0, 200.0),
            Vec2::new(4.0, 4.0)
        );
        assert_eq!(
            visible_extent(BOUNDS, Fit::Stretch, Vec2::splat(2.0), 800.0, 200.0),
            Vec2::new(2.0, 1.0)
        );
    }

    /// Contain and cover are Bevy's `AutoMin` / `AutoMax`: the default view
    /// renders bit-identically to those modes, which the snapshot references
    /// were rendered with.
    #[test]
    fn contain_and_cover_match_bevys_auto_scaling_modes() {
        // Includes the snapshot sizes and the viewport of exactly the bounds' aspect.
        let viewports = [
            (763.0, 486.0),
            (763.0, 760.0),
            (1920.0, 1080.0),
            (1000.0, 500.0),
            (333.0, 777.0),
        ];
        let modes = [
            (
                Fit::Contain,
                ScalingMode::AutoMin {
                    min_width: BOUNDS.x,
                    min_height: BOUNDS.y,
                },
            ),
            (
                Fit::Cover,
                ScalingMode::AutoMax {
                    max_width: BOUNDS.x,
                    max_height: BOUNDS.y,
                },
            ),
        ];
        for (fit, mode) in modes {
            for (width, height) in viewports {
                let mut bevy = OrthographicProjection::default_3d();
                bevy.scaling_mode = mode;
                bevy.update(width, height);
                let mut ours = FitProjection {
                    bounds: BOUNDS,
                    fit,
                    zoom: NO_ZOOM,
                    slot: None,
                    ortho: OrthographicProjection::default_3d(),
                };
                ours.update(width, height);
                assert_eq!(ours.ortho.area, bevy.area, "{fit:?} at {width}x{height}");
                assert_eq!(
                    ours.get_clip_from_view(),
                    bevy.get_clip_from_view(),
                    "{fit:?} at {width}x{height}"
                );
            }
        }
    }

    /// A rectangle inside the target is the viewport, whole; one reaching
    /// past an edge is cut at the edge, the cut part a sub view of the whole
    /// rectangle; an empty one, or one wholly outside, draws nothing.
    #[test]
    fn a_placement_is_the_part_of_its_rectangle_inside_the_target() {
        let target = UVec2::new(800, 600);
        let rect = |x0, y0, x1, y1| IRect::new(x0, y0, x1, y1);
        let urect = |x0, y0, x1, y1| URect::new(x0, y0, x1, y1);

        assert_eq!(
            placement(rect(100, 50, 500, 350), target),
            Some((urect(100, 50, 500, 350), None))
        );
        // Half past the left edge: the right half, offset by the cut.
        assert_eq!(
            placement(rect(-200, 50, 200, 350), target),
            Some((
                urect(0, 50, 200, 350),
                Some(SubCameraView {
                    full_size: UVec2::new(400, 300),
                    offset: Vec2::new(200.0, 0.0),
                    size: UVec2::new(200, 300),
                })
            ))
        );
        // Past the bottom-right corner: the top-left part, no offset.
        assert_eq!(
            placement(rect(700, 500, 1100, 800), target),
            Some((
                urect(700, 500, 800, 600),
                Some(SubCameraView {
                    full_size: UVec2::new(400, 300),
                    offset: Vec2::ZERO,
                    size: UVec2::new(100, 100),
                })
            ))
        );
        assert_eq!(placement(rect(100, 100, 100, 400), target), None);
        assert_eq!(placement(rect(-400, 0, 0, 300), target), None);
        assert_eq!(placement(rect(0, 600, 400, 900), target), None);
        assert_eq!(placement(rect(900, 0, 1300, 300), target), None);
    }

    /// A camera showing part of its rectangle projects every point where the
    /// whole rectangle's projection puts it: the sub view is a crop, not a
    /// refit — under each fit and an anisotropic zoom.
    #[test]
    fn a_sub_view_crops_the_whole_rectangles_projection() {
        let full = UVec2::new(400, 300);
        let sub_view = SubCameraView {
            full_size: full,
            offset: Vec2::new(250.0, 40.0),
            size: UVec2::new(150, 200),
        };
        for fit in [Fit::Contain, Fit::Cover, Fit::Stretch] {
            for zoom in [NO_ZOOM, Vec2::new(2.0, 0.5)] {
                let projection = |slot| {
                    let mut projection = FitProjection {
                        bounds: BOUNDS,
                        fit,
                        zoom,
                        slot,
                        ortho: OrthographicProjection::default_3d(),
                    };
                    // Bevy hands the projection the viewport's size: the
                    // visible part's, for the cropped camera.
                    let size = if slot.is_some() {
                        sub_view.size.as_vec2()
                    } else {
                        full.as_vec2()
                    };
                    projection.update(size.x, size.y);
                    projection
                };
                let whole = projection(None).get_clip_from_view();
                let part = projection(Some(full.as_vec2())).get_clip_from_view_for_sub(&sub_view);
                // A point of the view, in the whole rectangle's pixels (y
                // down) and in the visible part's.
                let pixel = |clip: Mat4, point: Vec3, size: Vec2| {
                    let ndc = clip.project_point3(point);
                    Vec2::new((ndc.x + 1.0) / 2.0 * size.x, (1.0 - ndc.y) / 2.0 * size.y)
                };
                for point in [
                    Vec3::new(0.0, 0.0, -1.0),
                    Vec3::new(1.5, -0.7, -10.0),
                    Vec3::new(-2.0, 1.0, -50.0),
                ] {
                    let in_whole = pixel(whole, point, full.as_vec2());
                    let in_part = pixel(part, point, sub_view.size.as_vec2()) + sub_view.offset;
                    assert!(
                        in_whole.distance(in_part) < 1e-3,
                        "{fit:?} ×{zoom}: {point} at {in_whole} in the whole, {in_part} in the part"
                    );
                }
            }
        }
    }

    /// An app running only what answers loads: the requests drained, a
    /// failed scene answered. No GLB loader is registered, so every scene
    /// fails to load.
    fn answering_app() -> (App, std::sync::mpsc::Sender<ViewEvent>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut app = App::new();
        FaceAssets::register(&mut app);
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<WorldAsset>()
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
            .insert_resource(ViewOptions {
                background: Color::BLACK,
                fit: Fit::Contain,
                zoom: Vec2::ONE,
                ambient: std::f32::consts::FRAC_PI_2,
                unlit: false,
            })
            .insert_resource(ViewEvents(Mutex::new(receiver)))
            .add_message::<FaceEvent>()
            .add_plugins(ControlsPlugin)
            .add_systems(
                Update,
                (
                    answering_systems(),
                    name_control_views.in_set(InstanceSystems::Index),
                ),
            );
        (app, sender)
    }

    fn load(face_id: &str) -> ViewEvent {
        ViewEvent::LoadFace {
            face_id: face_id.into(),
            meta: Box::new(FaceMeta {
                asset: AssetMeta::default(),
                bundle: Default::default(),
            }),
            glb: b"not a GLB".to_vec(),
            rig: vizij_arora_hal::RigHal::new(),
        }
    }

    /// Run frames until `count` answers have come, or give up.
    fn answers(
        app: &mut App,
        cursor: &mut bevy::ecs::message::MessageCursor<FaceEvent>,
        count: usize,
    ) -> Vec<FaceEvent> {
        let mut seen = Vec::new();
        for _ in 0..200 {
            app.update();
            let messages = app.world().resource::<Messages<FaceEvent>>();
            seen.extend(cursor.read(messages).cloned());
            if seen.len() >= count {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        seen
    }

    fn transform_on(key: &str, face_id: &str) -> ViewEvent {
        ViewEvent::Control(
            serde_json::from_value(serde_json::json!({
                "op": "add",
                "key": key,
                "control": {
                    "kind": "transform",
                    "target": { "kind": "instance", "instance": face_id },
                },
            }))
            .expect("a control command"),
        )
    }

    /// A joint control, and a goal naming no view, are refused where they
    /// are asked for, and never reach the controls' queue; a transform
    /// control on a face, and a goal naming the face it is used through, are
    /// taken.
    #[test]
    fn controls_a_face_cannot_place_are_refused() {
        let command = |value: serde_json::Value| {
            serde_json::from_value::<ControlCommand>(value).expect("a control command")
        };
        let joint = command(serde_json::json!({
            "op": "add",
            "key": "neck",
            "control": { "kind": "joint", "instance": "face", "joint": "neck" },
        }));
        let goal = |key: &str, view: Option<&str>| {
            let mut target = serde_json::json!({
                "kind": "goal",
                "pose": { "position": [0, 0, 0] },
            });
            if let Some(view) = view {
                target["view"] = view.into();
            }
            command(serde_json::json!({
                "op": "add",
                "key": key,
                "control": { "kind": "transform", "target": target },
            }))
        };
        assert!(refuse_controls(&joint).unwrap_err().contains("no joints"));
        assert!(refuse_controls(&goal("aim", None))
            .unwrap_err()
            .contains("names no view"));
        assert_eq!(refuse_controls(&goal("aim", Some("face"))), Ok(()));

        // What the intake queued, read before the controls carry it out.
        #[derive(Resource, Default)]
        struct Queued(Vec<String>);
        let (mut app, sender) = answering_app();
        app.init_resource::<Queued>().add_systems(
            Update,
            (|commands: Res<ControlCommands>, mut queued: ResMut<Queued>| {
                queued
                    .0
                    .extend(commands.0.iter().filter_map(|command| match command {
                        ControlCommand::Add { key, .. } => Some(key.clone()),
                        _ => None,
                    }));
            })
            .after(InstanceSystems::Intake)
            .before(ControlSystems::Commands),
        );
        sender.send(ViewEvent::Control(joint)).unwrap();
        sender
            .send(ViewEvent::Control(goal("anywhere", None)))
            .unwrap();
        sender.send(transform_on("move", "face")).unwrap();
        sender
            .send(ViewEvent::Control(goal("aim", Some("face"))))
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<Queued>().0, ["move", "aim"]);
    }

    /// A control sent for a face that is unloaded before it is placed goes
    /// with the face, and does not land on a face loaded under the same id
    /// after it: neither a control on the face nor a goal used through its
    /// camera. Another face's control is placed.
    #[test]
    fn an_unload_forgets_the_controls_sent_for_its_face() {
        let (mut app, sender) = answering_app();
        for event in [
            load("a"),
            load("b"),
            transform_on("on-a", "a"),
            goal_through("through-a", "a"),
            transform_on("on-b", "b"),
            ViewEvent::UnloadFace {
                face_id: "a".into(),
            },
            load("a"),
        ] {
            sender.send(event).unwrap();
        }
        // One frame: a face's scene here soon fails (nothing loads its GLB),
        // taking the controls on it; until then a control on it waits.
        app.update();
        let controls = app.world().resource::<Controls>();
        let waiting: Vec<&str> = app
            .world()
            .resource::<ControlCommands>()
            .0
            .iter()
            .map(ControlCommand::key)
            .collect();
        assert!(
            controls.gizmo("on-b").is_some() || waiting == ["on-b"],
            "another face's is kept: waiting {waiting:?}"
        );
        for key in ["on-a", "through-a"] {
            assert!(controls.gizmo(key).is_none(), "{key} went with its face");
            assert!(!waiting.contains(&key), "{key} is not waiting");
        }
    }

    /// An unload takes the face's selection with it, so a face loaded under
    /// the same id later starts with nothing outlined; another face's
    /// selection stays.
    #[test]
    fn an_unload_clears_the_faces_selection() {
        let (mut app, sender) = answering_app();
        for face_id in ["a", "b"] {
            sender
                .send(ViewEvent::SetSelection {
                    face_id: face_id.into(),
                    elements: vec!["eye".into()],
                })
                .unwrap();
        }
        app.update();
        let selected =
            |app: &App, face_id: &str| app.world().resource::<Selections>().0.contains_key(face_id);
        assert!(selected(&app, "a") && selected(&app, "b"));
        sender
            .send(ViewEvent::UnloadFace {
                face_id: "a".into(),
            })
            .unwrap();
        app.update();
        assert!(!selected(&app, "a"), "the unloaded face's selection went");
        assert!(selected(&app, "b"), "another face's stays");
    }

    fn failed(face_id: &str, error: &str) -> FaceEvent {
        FaceEvent::LoadFailed {
            face_id: face_id.into(),
            error: error.into(),
        }
    }

    /// A load replaced before its scene is indexed, and one whose instance
    /// is unloaded, are each answered once, in the order they were asked
    /// for, and take their face down.
    #[test]
    fn an_unanswered_load_replaced_or_unloaded_fails_saying_why() {
        let (mut app, sender) = answering_app();
        let mut cursor = app.world().resource::<Messages<FaceEvent>>().get_cursor();
        sender.send(load("a")).unwrap();
        sender.send(load("a")).unwrap();
        sender
            .send(ViewEvent::UnloadFace {
                face_id: "a".into(),
            })
            .unwrap();
        assert_eq!(
            answers(&mut app, &mut cursor, 2),
            [failed("a", REPLACED), failed("a", UNLOADED)]
        );
        let mut faces = app.world_mut().query::<&EntityInstance>();
        assert_eq!(faces.iter(app.world()).count(), 0);
        assert_eq!(answers(&mut app, &mut cursor, 1), [], "nothing more");
    }

    /// A load whose scene fails to load is answered with the loader's
    /// error, and the face it was to replace is the instance's face again.
    #[test]
    fn a_scene_that_fails_to_load_answers_its_load_and_keeps_the_face_before() {
        let (mut app, sender) = answering_app();
        let mut cursor = app.world().resource::<Messages<FaceEvent>>().get_cursor();
        let shown = app
            .world_mut()
            .spawn((
                EntityInstance {
                    id: "a".into(),
                    asset_path: String::new(),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings::default(),
                    camera: Entity::PLACEHOLDER,
                    draw_order: drawing_order(0),
                    ready: true,
                },
                Face {
                    bundle: Default::default(),
                    rig: vizij_arora_hal::RigHal::new(),
                    slot: 0,
                    pose: PoseState::default(),
                },
                LoadReport {
                    serial: 0,
                    answer: Answer::Loaded,
                },
            ))
            .id();
        app.world_mut().resource_mut::<Slots>().take();
        // An older face under the id, superseded by the one shown.
        let older = app
            .world_mut()
            .spawn((
                EntityInstance {
                    id: "a".into(),
                    asset_path: String::new(),
                    meta: AssetMeta::default(),
                    bindings: SceneBindings::default(),
                    camera: Entity::PLACEHOLDER,
                    draw_order: drawing_order(1),
                    ready: false,
                },
                Face {
                    bundle: Default::default(),
                    rig: vizij_arora_hal::RigHal::new(),
                    slot: 1,
                    pose: PoseState::default(),
                },
                LoadReport {
                    serial: 0,
                    answer: Answer::Loaded,
                },
                Superseded,
            ))
            .id();
        app.world_mut().get_mut::<LoadReport>(shown).unwrap().serial = 1;
        app.world_mut().resource_mut::<Slots>().take();
        sender.send(load("a")).unwrap();
        let told = answers(&mut app, &mut cursor, 1);
        let [FaceEvent::LoadFailed { face_id, error }] = told.as_slice() else {
            panic!("one failure, got {told:?}");
        };
        assert_eq!(face_id, "a");
        assert!(
            error != REPLACED && error != UNLOADED,
            "the loader's: {error}"
        );
        app.update();
        assert!(!app.world().entity(shown).contains::<Superseded>());
        assert!(
            app.world().entity(older).contains::<Superseded>(),
            "only the newest face before is current again"
        );
        let mut faces = app.world_mut().query::<&EntityInstance>();
        assert_eq!(
            faces.iter(app.world()).count(),
            2,
            "the failed face is gone"
        );
    }

    /// A load or an unload in a later frame than the load it cancels, while
    /// that load is still unanswered, answers it as replaced or unloaded.
    #[test]
    fn a_later_reload_or_unload_answers_the_load_it_cancels() {
        let (mut app, sender) = answering_app();
        let mut cursor = app.world().resource::<Messages<FaceEvent>>().get_cursor();
        sender.send(load("a")).unwrap();
        app.update();
        sender.send(load("a")).unwrap();
        app.update();
        sender
            .send(ViewEvent::UnloadFace {
                face_id: "a".into(),
            })
            .unwrap();
        assert_eq!(
            answers(&mut app, &mut cursor, 2),
            [failed("a", REPLACED), failed("a", UNLOADED)]
        );
    }

    /// A control sent in the same batch as its face's load finds the face:
    /// neither a goal used through the face, by its id, nor a control on the
    /// face is refused; each waits for the load's answer. When the load fails
    /// with no face before it, neither is left waiting.
    #[test]
    fn a_control_sent_with_its_faces_load_finds_the_face() {
        let (mut app, sender) = answering_app();
        let mut cursor = app.world().resource::<Messages<FaceEvent>>().get_cursor();
        sender.send(load("a")).unwrap();
        sender.send(goal_through("goal", "a")).unwrap();
        sender.send(transform_on("on-a", "a")).unwrap();
        app.update();
        assert_eq!(
            waiting_keys(&app),
            ["goal", "on-a"],
            "both wait for the face"
        );
        let told = answers(&mut app, &mut cursor, 1);
        assert!(
            matches!(told.as_slice(), [FaceEvent::LoadFailed { .. }]),
            "{told:?}"
        );
        app.update();
        assert_eq!(
            waiting_keys(&app),
            Vec::<String>::new(),
            "nothing waits for good"
        );
        assert!(app.world().resource::<Controls>().gizmo("goal").is_none());
    }

    fn goal_through(key: &str, view: &str) -> ViewEvent {
        ViewEvent::Control(
            serde_json::from_value(serde_json::json!({
                "op": "add",
                "key": key,
                "control": {
                    "kind": "transform",
                    "target": {
                        "kind": "goal",
                        "pose": { "position": [0, 0, 0] },
                        "view": view,
                    },
                },
            }))
            .expect("a control command"),
        )
    }

    /// The keys of the control commands still waiting.
    fn waiting_keys(app: &App) -> Vec<String> {
        app.world()
            .resource::<ControlCommands>()
            .0
            .iter()
            .map(|command| command.key().to_string())
            .collect()
    }

    /// A face shown under `id`, drawn and answered `Loaded`, with a camera
    /// carrying what [`ViewEvent::LoadFace`] gives one and the view name a
    /// shown face's camera carries: what a reload replaces.
    fn shown_face(app: &mut App, id: &str) -> (Entity, Entity) {
        let slot = app.world_mut().resource_mut::<Slots>().take();
        let options = app.world().resource::<ViewOptions>().clone();
        let asset_path = app.world().resource::<FaceAssets>().push(id, Vec::new());
        let camera = app
            .world_mut()
            .spawn(camera_for(
                Framing::of(&AssetMeta::default(), &options, None),
                slot,
                None,
            ))
            .id();
        let face = app
            .world_mut()
            .spawn((
                EntityInstance {
                    id: id.into(),
                    asset_path,
                    meta: AssetMeta::default(),
                    bindings: SceneBindings {
                        indexed: true,
                        ..SceneBindings::default()
                    },
                    camera,
                    draw_order: drawing_order(slot),
                    ready: true,
                },
                Face {
                    bundle: Default::default(),
                    rig: vizij_arora_hal::RigHal::new(),
                    slot,
                    pose: PoseState::default(),
                },
                LoadReport {
                    serial: 0,
                    answer: Answer::Loaded,
                },
                Transform::from_translation(slot_origin(slot)),
            ))
            .id();
        app.world_mut().entity_mut(camera).insert((
            ViewOf(face),
            ControlView(id.into()),
            ControlSize {
                transform: Some(FACE_CONTROL_SIZE),
                joint: Some(FACE_CONTROL_SIZE),
            },
        ));
        (face, camera)
    }

    /// The cameras answering to the view `name`.
    fn answering(app: &mut App, name: &str) -> Vec<Entity> {
        let mut named = app.world_mut().query::<(Entity, &ControlView)>();
        named
            .iter(app.world())
            .filter(|(_, view)| view.0 == name)
            .map(|(camera, _)| camera)
            .collect()
    }

    /// The camera the control under `key` is used through, once placed.
    fn used_through(app: &App, key: &str) -> Option<Entity> {
        let gizmo = app.world().resource::<Controls>().gizmo(key)?;
        app.world()
            .get::<arora_visuals::transform_gizmo::TransformGizmo>(gizmo)
            .map(|gizmo| gizmo.camera)
    }

    /// The modifier keys a front end says are held reach the drags in the
    /// next frame, the last set winning however many were set between
    /// frames, and every event of a drag carries them and its gesture, as the
    /// page hears it: a `cancel` with no pose or scale.
    #[test]
    fn a_front_ends_modifiers_are_stamped_on_each_drag_event() {
        use arora_visuals::transform_gizmo::{DragPhase, GizmoDrag, GizmoHandle, TransformGizmo};

        let (mut app, sender) = answering_app();
        shown_face(&mut app, "a");
        sender.send(goal_through("goal", "a")).unwrap();
        app.update();
        let gizmo = app
            .world()
            .resource::<Controls>()
            .gizmo("goal")
            .expect("the goal placed");

        let held = app.world().resource::<HeldModifiers>().clone();
        for shift in [false, true, false, true] {
            held.set(Modifiers {
                shift,
                meta: true,
                ..default()
            });
        }
        app.update();
        assert_eq!(
            *app.world().resource::<Modifiers>(),
            Modifiers {
                shift: true,
                meta: true,
                ..default()
            },
            "the last set"
        );

        let target = app
            .world()
            .get::<TransformGizmo>(gizmo)
            .expect("a transform gizmo")
            .target;
        for phase in [DragPhase::Start, DragPhase::Cancel] {
            app.world_mut().trigger(GizmoDrag {
                entity: gizmo,
                target,
                handle: GizmoHandle::Arrow(0),
                phase,
                gesture: 4,
                transform: Transform::default(),
            });
        }
        let sent: Vec<serde_json::Value> =
            std::mem::take(&mut app.world_mut().resource_mut::<ControlEvents>().0)
                .iter()
                .map(|event| serde_json::to_value(event).expect("serialises"))
                .collect();
        let phases: Vec<_> = sent.iter().map(|event| event["phase"].clone()).collect();
        assert_eq!(phases, ["start", "cancel"]);
        let held = serde_json::json!({ "alt": false, "shift": true, "meta": true, "ctrl": false });
        for event in &sent {
            assert_eq!(event["key"], "goal");
            assert_eq!(event["gesture"], 4, "{event}");
            assert_eq!(event["modifiers"], held, "{event}");
            assert!(
                event.get("value").is_none(),
                "a face's controls have no value"
            );
        }
        assert!(sent[0].get("pose").is_some());
        assert!(
            sent[1].get("pose").is_none() && sent[1].get("scale").is_none(),
            "a cancel carries nothing to keep: {}",
            sent[1]
        );
    }

    /// A front end's cancel reaches the drags in the frame's intake, before
    /// the gizmos handle the pointer in it.
    #[test]
    fn a_front_ends_cancel_reaches_the_drags() {
        // Whether a cancel is waiting is the drags' own: their `Debug` is the
        // one reading of it they give.
        let waiting = |app: &App| {
            format!("{:?}", app.world().resource::<GizmoDrags>()).contains("cancel: true")
        };
        let (mut app, sender) = answering_app();
        app.update();
        assert!(!waiting(&app));
        sender.send(ViewEvent::CancelDrag).unwrap();
        app.update();
        assert!(waiting(&app), "{:?}", app.world().resource::<GizmoDrags>());
    }

    /// A goal sent with a reload of the face it names waits for the reload's
    /// answer, rather than taking the camera of the face being replaced, and
    /// once the new face has loaded it is used through the new face's
    /// camera, so it stays when the replaced face is retired.
    #[test]
    fn a_goal_sent_during_a_reload_lands_on_the_new_face() {
        use bevy::ecs::system::RunSystemOnce;

        let (mut app, sender) = answering_app();
        let (old, old_camera) = shown_face(&mut app, "a");
        app.update();
        assert_eq!(answering(&mut app, "a"), [old_camera]);

        sender.send(load("a")).unwrap();
        sender.send(goal_through("aim", "a")).unwrap();
        app.update();
        assert_eq!(
            answering(&mut app, "a"),
            [],
            "no camera answers to the face while its reload is unanswered"
        );
        assert_eq!(used_through(&app, "aim"), None, "the goal waits");
        assert_eq!(waiting_keys(&app), ["aim"]);

        // The reload's scene indexed, as `index_faces` leaves it.
        let mut faces = app
            .world_mut()
            .query::<(Entity, &mut EntityInstance, &mut LoadReport)>();
        let mut new_camera = None;
        for (entity, mut instance, mut report) in faces.iter_mut(app.world_mut()) {
            if entity != old {
                instance.bindings.indexed = true;
                report.answer = Answer::Loaded;
                new_camera = Some(instance.camera);
            }
        }
        let new_camera = new_camera.expect("the reload's face");
        app.update();
        assert_eq!(answering(&mut app, "a"), [new_camera]);
        assert_eq!(used_through(&app, "aim"), Some(new_camera));

        // The new face drawn: the replaced face goes, the goal stays.
        let mut faces = app.world_mut().query::<(Entity, &mut EntityInstance)>();
        for (entity, mut instance) in faces.iter_mut(app.world_mut()) {
            if entity != old {
                instance.ready = true;
            }
        }
        app.world_mut()
            .run_system_once(retire_superseded)
            .expect("runs");
        app.update();
        assert!(app.world().get_entity(old_camera).is_err(), "retired");
        assert_eq!(
            used_through(&app, "aim"),
            Some(new_camera),
            "the goal stays"
        );
    }

    /// A goal sent with a reload whose scene fails waits for the answer,
    /// rather than taking the camera of the failing load, and is then used
    /// through the face that still shows.
    #[test]
    fn a_goal_sent_during_a_failed_reload_lands_on_the_face_kept() {
        let (mut app, sender) = answering_app();
        let mut cursor = app.world().resource::<Messages<FaceEvent>>().get_cursor();
        let (_, kept_camera) = shown_face(&mut app, "a");
        app.update();

        sender.send(load("a")).unwrap();
        sender.send(goal_through("aim", "a")).unwrap();
        app.update();
        assert_eq!(answering(&mut app, "a"), []);
        assert_eq!(used_through(&app, "aim"), None, "the goal waits");

        let told = answers(&mut app, &mut cursor, 1);
        assert!(
            matches!(told.as_slice(), [FaceEvent::LoadFailed { .. }]),
            "{told:?}"
        );
        app.update();
        assert_eq!(answering(&mut app, "a"), [kept_camera]);
        assert_eq!(used_through(&app, "aim"), Some(kept_camera));
    }

    /// A face is told ready as the shared layer reports it, saying whether
    /// it was seen drawn; a report for anything but a current face says
    /// nothing.
    #[test]
    fn ready_says_what_the_shared_layer_saw() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Messages<FaceEvent>>();
        world.init_resource::<Messages<drawn::InstanceReady>>();
        let quick = world
            .spawn(LoadReport {
                serial: 0,
                answer: Answer::Loaded,
            })
            .id();
        let slow = world
            .spawn(LoadReport {
                serial: 1,
                answer: Answer::Loaded,
            })
            .id();
        let replaced = world
            .spawn((
                LoadReport {
                    serial: 2,
                    answer: Answer::Loaded,
                },
                Superseded,
            ))
            .id();
        let not_a_face = world.spawn_empty().id();
        for (instance, id, drawn) in [
            (quick, "quick", true),
            (slow, "slow", false),
            (replaced, "replaced", true),
            (not_a_face, "other", true),
        ] {
            world.write_message(drawn::InstanceReady {
                instance,
                id: id.into(),
                drawn,
            });
        }
        world.run_system_once(report_ready).expect("runs");
        let messages = world.resource::<Messages<FaceEvent>>();
        let told: Vec<_> = messages.get_cursor().read(messages).cloned().collect();
        assert_eq!(
            told,
            [
                FaceEvent::Ready {
                    face_id: "quick".into(),
                    drawn: true
                },
                FaceEvent::Ready {
                    face_id: "slow".into(),
                    drawn: false
                },
            ]
        );
    }
}
