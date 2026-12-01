use super::*;
use bevy::asset::AssetMetaCheck;
use bevy::gltf::GltfPlugin;
use serde_json::json;

fn app() -> App {
    let mut app = App::new();
    // A host's existing memory source is registered independently. The face
    // layer adds its own source before the same AssetPlugin is constructed.
    app.register_asset_source(
        "host-model",
        AssetSourceBuilder::new(|| {
            Box::new(MemoryAssetReader {
                root: Dir::default(),
            })
        }),
    );
    app.add_plugins((
        MinimalPlugins,
        FaceLayerPlugin { first_layer: 12 },
        AssetPlugin {
            meta_check: AssetMetaCheck::Never,
            ..default()
        },
        bevy::transform::TransformPlugin,
        bevy::image::ImagePlugin::default(),
        bevy::mesh::MeshPlugin,
        bevy::world_serialization::WorldSerializationPlugin,
        bevy::scene::ScenePlugin,
        GltfPlugin::default(),
    ))
    .init_asset::<StandardMaterial>();
    app.finish();
    app.cleanup();
    app
}

fn glb(json: serde_json::Value) -> Vec<u8> {
    let mut json = serde_json::to_vec(&json).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"glTF");
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&((20 + json.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"JSON");
    bytes.extend_from_slice(&json);
    bytes
}

fn primitive_face() -> Vec<u8> {
    let fixed = |value: serde_json::Value| json!({ "animated": false, "value": value });
    let mut face = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["RobotData"],
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [
            { "name": "root", "children": [1, 2], "extensions": { "RobotData": {
                "id": "root-element", "name": "Root", "type": "group",
                "rootBounds": { "center": { "x": 0.0, "y": 0.0 }, "size": { "x": 4.0, "y": 2.0 } }
            }}},
            { "name": "eye", "extensions": { "RobotData": {
                "id": "eye-element", "name": "Eye", "type": "ellipse", "material": "basic",
                "features": {
                    "translation.x": fixed(json!(0.5)),
                    "translation.y": fixed(json!(0.0)),
                    "translation.z": fixed(json!(0.1)),
                    "width": fixed(json!(0.8)),
                    "height": { "animated": true, "value": { "id": "eye-height", "type": "number", "default": 0.5 } },
                    "fillColor": fixed(json!({ "r": 0.2, "g": 0.7, "b": 1.0 })),
                    "fillOpacity": fixed(json!(0.9))
                }
            }}},
            { "name": "backdrop", "extensions": { "RobotData": {
                "id": "backdrop-element", "name": "Backdrop", "type": "rectangle", "material": "basic",
                "features": { "width": fixed(json!(3.0)), "height": fixed(json!(1.8)), "fillColor": fixed(json!({ "r": 0.1, "g": 0.1, "b": 0.1 })) }
            }}}
        ]
    });
    let mut other_eye = face["nodes"][1].clone();
    other_eye["name"] = json!("other-eye");
    other_eye["extensions"]["RobotData"]["features"]["translation.x"] = fixed(json!(-0.5));
    other_eye["extensions"]["RobotData"]["id"] = json!("other-eye-element");
    let color = json!({ "animated": true, "value": { "id": "backdrop-color", "name": "Backdrop Color", "type": "rgb", "default": { "r": 0.1, "g": 0.2, "b": 0.3 } } });
    for axis in ["r", "g", "b"] {
        face["nodes"][2]["extensions"]["RobotData"]["features"][format!("fillColor.{axis}")] =
            color.clone();
    }
    face["nodes"].as_array_mut().unwrap().push(other_eye);
    face["nodes"][0]["children"]
        .as_array_mut()
        .unwrap()
        .push(json!(3));
    glb(face)
}

fn send(app: &mut App, command: FaceCommand) {
    app.world_mut().write_message(command);
}

fn wait_loaded(app: &mut App, face: &str) -> Entity {
    for _ in 0..1000 {
        app.update();
        if let Some(root) = app.world().resource::<Faces>().0.get(face).copied() {
            if app
                .world()
                .get::<EntityInstance>(root)
                .unwrap()
                .bindings
                .indexed
            {
                return root;
            }
        }
        let failed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<FaceEvent>>()
            .drain()
            .filter_map(|event| match event {
                FaceEvent::LoadFailed { error, .. } => Some(error),
                _ => None,
            })
            .collect();
        assert!(failed.is_empty(), "load failed: {failed:?}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("synthetic face did not finish loading");
}

#[test]
fn loads_a_json_only_primitive_face_and_reports_animatables() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let instance = app.world().get::<EntityInstance>(root).unwrap();
    assert!(
        !instance.ready,
        "indexing does not confirm a GPU frame was drawn"
    );
    let eye = instance.bindings.elements["eye-element"];
    let backdrop = instance.bindings.elements["backdrop-element"];
    assert!(app.world().get::<Mesh3d>(eye.mesh.unwrap()).is_some());
    assert!(app.world().get::<Mesh3d>(backdrop.mesh.unwrap()).is_some());
    assert_eq!(
        app.world().get::<Transform>(eye.node).unwrap().scale,
        Vec3::new(0.8, 0.5, 1.0)
    );
    assert_eq!(
        app.world().get::<Transform>(eye.node).unwrap().translation,
        Vec3::new(0.5, 0.0, 0.1)
    );
    assert!(
        !app.world()
            .get::<Camera>(instance.camera)
            .unwrap()
            .is_active,
        "no target means no drawing"
    );
    let events: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<FaceEvent>>()
        .drain()
        .collect();
    assert!(events.iter().any(|event| matches!(event,
        FaceEvent::Loaded { face, animatables } if face == "face" && animatables.iter().any(|(id, _)| id == "eye-height")
    )));
}

#[test]
fn host_values_move_a_primitive_and_persist_until_the_next_write() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    // Queued in the same frame as the load: applied when indexing completes.
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.05),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .node;
    let other_eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["other-eye-element"]
        .node;
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.05);
    assert_eq!(
        app.world().get::<Transform>(other_eye).unwrap().scale.y,
        0.05,
        "one animatable drives both generated eyes"
    );
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.05);
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-element".into(),
            feature: Some("translation.x".into()),
            value: FaceValue::Scalar(1.2),
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<Transform>(eye).unwrap().translation.x,
        1.2
    );
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.5),
        },
    );
    app.update();
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.5);
    assert_eq!(
        app.world().get::<Transform>(other_eye).unwrap().scale.y,
        0.5
    );
}

#[test]
fn an_element_material_write_reaches_its_generated_mesh() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-element".into(),
            feature: Some("color".into()),
            value: FaceValue::Triple([1.0, 0.0, 0.25]),
        },
    );
    app.update();
    let mesh = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .mesh
        .unwrap();
    let handle = &app
        .world()
        .get::<MeshMaterial3d<StandardMaterial>>(mesh)
        .unwrap()
        .0;
    let color = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(handle)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!([color.red, color.green, color.blue], [1.0, 0.0, 0.25]);
}

#[test]
fn a_whole_color_referenced_by_axis_features_binds_all_channels() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "backdrop-color".into(),
            feature: None,
            value: FaceValue::Triple([0.9, 0.6, 0.2]),
        },
    );
    app.update();
    let instance = app.world().get::<EntityInstance>(root).unwrap();
    let mesh = instance.bindings.elements["backdrop-element"].mesh.unwrap();
    let handle = &app
        .world()
        .get::<MeshMaterial3d<StandardMaterial>>(mesh)
        .unwrap()
        .0;
    let color = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(handle)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!([color.red, color.green, color.blue], [0.9, 0.6, 0.2]);
}

#[test]
fn unload_removes_the_scene_camera_and_in_memory_glb() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let instance = app.world().get::<EntityInstance>(root).unwrap();
    let camera = instance.camera;
    let path = instance.asset_path.clone();
    assert!(app
        .world()
        .resource::<FaceAssets>()
        .dir
        .get_asset(Path::new(&path))
        .is_some());
    let nodes = subtree(app.world(), root);
    send(
        &mut app,
        FaceCommand::Unload {
            face: "face".into(),
        },
    );
    app.update();
    assert!(app.world().get_entity(root).is_err());
    assert!(app.world().get_entity(camera).is_err());
    assert!(nodes
        .iter()
        .all(|entity| app.world().get_entity(*entity).is_err()));
    assert!(!app.world().resource::<Faces>().0.contains_key("face"));
    assert!(app
        .world()
        .resource::<FaceAssets>()
        .dir
        .get_asset(Path::new(&path))
        .is_none());
}

#[test]
fn a_glb_without_robotdata_fails_without_spawning_a_face() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "invalid".into(),
            glb: glb(
                json!({ "asset": { "version": "2.0" }, "scenes": [{ "nodes": [0] }], "scene": 0, "nodes": [{ "name": "plain" }] }),
            ),
        },
    );
    app.update();
    let events: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<FaceEvent>>()
        .drain()
        .collect();
    assert!(
        matches!(events.as_slice(), [FaceEvent::LoadFailed { face, error }] if face == "invalid" && error.contains("RobotData"))
    );
    assert!(app.world().resource::<Faces>().0.is_empty());
}

#[test]
fn a_host_target_activates_the_camera_and_none_deactivates_it() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: Some(image.clone()),
        },
    );
    app.update();
    let camera = app.world().get::<EntityInstance>(root).unwrap().camera;
    assert!(app.world().get::<Camera>(camera).unwrap().is_active);
    assert_eq!(
        app.world().get::<RenderTarget>(camera).unwrap().as_image(),
        Some(&image)
    );
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: None,
        },
    );
    app.update();
    assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
}

#[test]
fn an_update_writer_before_the_layer_applies_in_that_same_frame() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .node;
    app.add_systems(
        Update,
        (|mut queue: MessageWriter<FaceCommand>| {
            queue.write(FaceCommand::SetValue {
                face: "face".into(),
                target: "eye-height".into(),
                feature: None,
                value: FaceValue::Scalar(0.2),
            });
        })
        .before(FaceLayerSystems),
    );
    app.update();
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.2);
}

#[test]
fn authored_primitive_feature_names_change_the_generated_node_and_material() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    for (feature, value) in [
        ("height", 0.15),
        ("width", 0.3),
        ("fillColor.g", 0.4),
        ("fillOpacity", 0.25),
    ] {
        send(
            &mut app,
            FaceCommand::SetValue {
                face: "face".into(),
                target: "eye-element".into(),
                feature: Some(feature.into()),
                value: FaceValue::Scalar(value),
            },
        );
    }
    app.update();
    let eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"];
    let scale = app.world().get::<Transform>(eye.node).unwrap().scale;
    assert_eq!((scale.x, scale.y), (0.3, 0.15));
    let handle = &app
        .world()
        .get::<MeshMaterial3d<StandardMaterial>>(eye.mesh.unwrap())
        .unwrap()
        .0;
    let color = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(handle)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!(color.green, 0.4);
    assert_eq!(color.alpha, 0.25);
}
