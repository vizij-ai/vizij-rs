//! A host-owned window or HTML canvas, drawing and editing one face.
//! See `examples/README.md` for native and WebGPU build instructions.

#[path = "support/face.rs"]
mod face;

use bevy::prelude::*;
use bevy::window::WindowRef;
use vizij_face_layer::view::{
    Control, ControlCommand, ControlCommands, ControlEvents, ControlPresses, GizmoDrags, Holds,
    Mode, Modifiers, Picked, Selection, Selections, Target,
};
use vizij_face_layer::{FaceCommand, FaceLayerPlugin, FaceLayerSystems, FaceValue, FaceViewPlugin};

fn main() {
    App::new()
        .add_plugins(FaceLayerPlugin { first_layer: 12 })
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Face view — click to select and move; H hold, R release, Esc cancel".into(),
                resolution: (800, 500).into(),
                canvas: Some("#face-canvas".into()),
                fit_canvas_to_parent: true,
                ..default()
            }),
            ..default()
        }))
        .add_plugins(FaceViewPlugin)
        .add_systems(Startup, load)
        .add_systems(
            Update,
            (input, animate, select, write_controls)
                .chain()
                .before(FaceLayerSystems),
        )
        .run();
}

fn load(mut commands: MessageWriter<FaceCommand>) {
    commands.write(FaceCommand::Load {
        face: "face".into(),
        glb: face::glb(),
    });
    commands.write(FaceCommand::SetViewTarget {
        face: "face".into(),
        target: WindowRef::Primary,
    });
}

fn animate(time: Res<Time>, mut commands: MessageWriter<FaceCommand>) {
    commands.write(FaceCommand::SetValue {
        face: "face".into(),
        target: "eye-height".into(),
        feature: None,
        value: FaceValue::Scalar(0.4 + 0.35 * (time.elapsed_secs() * 2.0).sin()),
    });
}

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    mut modifiers: ResMut<Modifiers>,
    mut holds: ResMut<Holds>,
    mut drags: ResMut<GizmoDrags>,
) {
    *modifiers = Modifiers {
        alt: keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
        shift: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        meta: keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight]),
        ctrl: keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
    };
    if keys.just_pressed(KeyCode::KeyH) {
        holds.hold(
            "face",
            vec!["eye-height".parse().expect("example animatable id")],
        );
    }
    if keys.just_pressed(KeyCode::KeyR) {
        holds.release("face", None);
    }
    if keys.just_pressed(KeyCode::Escape) {
        drags.cancel_drag();
    }
}

fn select(
    mut picks: MessageReader<Picked>,
    mut selections: ResMut<Selections>,
    mut controls: ResMut<ControlCommands>,
) {
    for pick in picks.read().filter(|pick| pick.instance_id == "face") {
        let selected = pick.element_id.iter().cloned().map(Selection::of).collect();
        selections.0.insert("face".into(), selected);
        controls.0.push(ControlCommand::Remove {
            key: "selected".into(),
        });
        if let Some(element) = &pick.element_id {
            controls.0.push(ControlCommand::Add {
                key: "selected".into(),
                control: Control::Transform {
                    target: Target::Element {
                        instance: "face".into(),
                        id: element.clone(),
                    },
                    modes: Some(vec![Mode::Translate]),
                    local: false,
                    colors: None,
                    ring_colors: None,
                    ring_axes: None,
                    size: None,
                    face_viewer: true,
                },
            });
        }
    }
}

fn write_controls(
    mut events: ResMut<ControlEvents>,
    mut presses: ResMut<ControlPresses>,
    mut commands: ResMut<ControlCommands>,
) {
    for event in events.0.drain(..) {
        if let Some(pose) = event.pose {
            commands.0.push(ControlCommand::SetPose {
                key: event.key,
                pose,
                scale: event.scale,
            });
        }
    }
    presses.0.clear();
}
