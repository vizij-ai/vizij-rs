//! An opt-in interactive view of a render-only face.
//!
//! Add [`FaceViewPlugin`] after the host's engine plugins, including Bevy's
//! default picking plugins. The host creates a `Window` (whose `canvas`
//! selector can name an existing HTML canvas), then sends
//! [`crate::FaceCommand::SetViewTarget`]. The face keeps its own camera, id and
//! content layer. [`crate::FaceCommand::SetTarget`] still selects a host image or
//! deactivates the camera with `None`.
//!
//! The interaction types below are the shared layer's types, with no adapter
//! or device: read [`Picked`] messages, write [`Selections`], queue
//! [`ControlCommands`] and drain [`ControlEvents`] / [`ControlPresses`]. Goals
//! name their face id through `Target::Goal::view`. A face has no joint rig;
//! use transform controls on an element, the face, or a goal. Hosts keep
//! [`Modifiers`] current from their input state and may cancel a drag through
//! [`GizmoDrags`].
//!
//! [`Holds`] decline incoming animatable writes while the host keeps running.
//! Component holds keep the actual scene value; release takes the latest
//! host write without waiting for another command. Direct element-feature
//! writes remain available for editing a held output. Holds affect window
//! targets only; the existing image route keeps applying host values.

pub use arora_visuals::control::{
    Control, ControlCommand, ControlCommands, ControlEvents, ControlPresses, ControlSize,
    ControlView, Controls, Mode, Modifiers, Pose, Target,
};
pub use arora_visuals::drawn::InstanceReady;
pub use arora_visuals::hold::{HoldTarget, Holds};
pub use arora_visuals::pick::Picked;
pub use arora_visuals::select::{Highlight, Selection, Selections};
pub use arora_visuals::transform_gizmo::GizmoDrags;

use arora_visuals::control::ControlsPlugin;
use arora_visuals::drawn::{self, DrawnPlugin, Warming};
use arora_visuals::hold;
use arora_visuals::instance::{EntityInstance, InstanceSystems, ViewOf};
use arora_visuals::outline::{OutlinePlugin, OutlineSamples, OutlineView};
use arora_visuals::overlay::OverlayPlugin;
use arora_visuals::pick::PickPlugin;
use arora_visuals::transform_gizmo::TransformGizmoPlugin;
use arora_visuals::view_layer::ViewLayerSystems;
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::camera::RenderTarget;
use bevy::prelude::*;

use crate::{features, FaceState, FaceValue};

/// Installs shared picking, selection outlines, holds and transform controls
/// for window-target faces. It creates no window and selects no GPU backend.
///
/// Add this after the engine plugins. [`crate::FaceLayerPlugin`] still goes
/// before `AssetPlugin`, to register the face's in-memory asset source.
/// [`crate::FaceEvent::Loaded`] confirms indexing; [`InstanceReady`] separately
/// reports whether a GPU frame drew the complete face (`drawn: true`).
pub struct FaceViewPlugin;

impl Plugin for FaceViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Holds>()
            .add_plugins((
                DrawnPlugin,
                PickPlugin,
                OutlinePlugin,
                ControlsPlugin,
                TransformGizmoPlugin,
                OverlayPlugin,
            ))
            .add_systems(
                Update,
                (sync_views, drawn::ready_drawn_instances)
                    .chain()
                    .in_set(InstanceSystems::Index)
                    .after(crate::advance_faces),
            )
            .add_systems(
                PostUpdate,
                hide_image_aids
                    .after(ViewLayerSystems)
                    .before(VisibilitySystems::CheckVisibility),
            );
    }
}

#[derive(Component)]
struct InteractiveFaceView {
    control: bool,
    outline: bool,
    back_reference: bool,
    warming: bool,
}

pub(super) fn target_changed(world: &mut World, camera: Entity) {
    let Some(owned) = world.entity_mut(camera).take::<InteractiveFaceView>() else {
        return;
    };
    let mut camera = world.entity_mut(camera);
    if owned.control {
        camera.remove::<ControlView>();
    }
    if owned.outline {
        camera.remove::<OutlineView>();
    }
    if owned.back_reference {
        camera.remove::<ViewOf>();
    }
    if owned.warming {
        camera.remove::<Warming>();
    }
}

type ViewCamera = (
    &'static RenderTarget,
    Has<InteractiveFaceView>,
    Has<ControlView>,
    Has<OutlineView>,
    Has<ViewOf>,
    Has<Warming>,
);

fn sync_views(
    faces: Query<(Entity, &EntityInstance, &FaceState)>,
    cameras: Query<ViewCamera>,
    mut commands: Commands,
) {
    for (root, instance, state) in &faces {
        let Ok((RenderTarget::Window(_), false, control, outline, back_reference, warming)) =
            cameras.get(instance.camera)
        else {
            continue;
        };
        if !state.view_target || !instance.bindings.indexed {
            continue;
        }
        let mut camera = commands.entity(instance.camera);
        camera.insert(InteractiveFaceView {
            control: !control,
            outline: !outline,
            back_reference: !back_reference,
            warming: !warming,
        });
        if !control {
            camera.insert(ControlView(instance.id.clone()));
        }
        if !back_reference {
            camera.insert(ViewOf(root));
        }
        if !warming {
            camera.insert(Warming);
        }
        if !outline {
            camera.insert(OutlineView {
                colour: Color::srgba(1.0, 16.0 / 255.0, 16.0 / 255.0, 0.9),
                width: 3.0,
                fill: 0.0,
                samples: OutlineSamples::Full,
            });
        }
    }
}

// A stable camera can retain controls when its host switches to a texture.
// Keep their shared aid layers out of that image; returning to a window
// rejoins them through the shared view-layer pass.
fn hide_image_aids(
    faces: Query<(&EntityInstance, &FaceState)>,
    mut cameras: Query<(&RenderTarget, &mut RenderLayers)>,
) {
    for (instance, face) in &faces {
        let Ok((target, mut layers)) = cameras.get_mut(instance.camera) else {
            continue;
        };
        if face.view_used && !face.view_target && !matches!(target, RenderTarget::Window(_)) {
            let content = RenderLayers::none().with(face.layer);
            if *layers != content {
                *layers = content;
            }
        }
    }
}

pub(super) struct Resolved {
    pub value: Option<FaceValue>,
    pub retained: bool,
}

pub(super) fn resolve_value(
    world: &World,
    root: Entity,
    eulers: &arora_visuals::euler::EulerWrites,
    view_target: bool,
    target: &str,
    value: FaceValue,
) -> Resolved {
    if !view_target {
        return Resolved {
            value: Some(value),
            retained: false,
        };
    }
    let instance = world.get::<EntityInstance>(root).unwrap();
    let held = world
        .get_resource::<Holds>()
        .and_then(|holds| holds.of(&instance.id));
    let bound = instance
        .bindings
        .by_id
        .get(target)
        .and_then(|bindings| bindings.first());
    match (held, bound) {
        (Some(held), Some(bound)) if held.contains_key(target) => Resolved {
            value: hold::resolve(held, target, value, || {
                features::read_value(world, eulers, bound)
            }),
            retained: true,
        },
        _ => Resolved {
            value: Some(value),
            retained: false,
        },
    }
}

pub(super) fn forget_face(world: &mut World, face: &str) {
    if let Some(mut holds) = world.get_resource_mut::<Holds>() {
        holds.clear(face);
    }
    if let Some(mut selections) = world.get_resource_mut::<Selections>() {
        selections.0.remove(face);
    }
    if world.contains_resource::<ControlCommands>() && world.contains_resource::<Controls>() {
        world.resource_scope(|world, mut commands: Mut<ControlCommands>| {
            let placed = world.resource::<Controls>();
            commands.forget_instance(face, placed);
            commands.forget_view(face, placed);
        });
    }
}
