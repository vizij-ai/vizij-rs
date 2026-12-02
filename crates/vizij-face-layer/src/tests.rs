use super::*;
use bevy::asset::AssetMetaCheck;
use bevy::gltf::GltfPlugin;
use serde_json::json;

fn app() -> App {
    app_with_first_layer(12)
}

fn app_with_first_layer(first_layer: usize) -> App {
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
        FaceLayerPlugin { first_layer },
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

#[test]
fn two_faces_with_identical_names_have_distinct_bindings_targets_and_content_layers() {
    let mut app = app();
    for face in ["one", "two"] {
        send(
            &mut app,
            FaceCommand::Load {
                face: face.into(),
                glb: primitive_face(),
            },
        );
    }
    let one = wait_loaded(&mut app, "one");
    let two = wait_loaded(&mut app, "two");
    let image_one = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let image_two = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    for (face, height, target) in [
        ("one", 0.1, image_one.clone()),
        ("two", 0.9, image_two.clone()),
    ] {
        send(
            &mut app,
            FaceCommand::SetValue {
                face: face.into(),
                target: "eye-height".into(),
                feature: None,
                value: FaceValue::Scalar(height),
            },
        );
        send(
            &mut app,
            FaceCommand::SetTarget {
                face: face.into(),
                target: Some(target),
            },
        );
    }
    app.update();
    let main_camera = app
        .world_mut()
        .spawn((Camera3d::default(), RenderLayers::layer(0)))
        .id();
    for (root, layer, height, image) in [(one, 12, 0.1, image_one), (two, 13, 0.9, image_two)] {
        let instance = app.world().get::<EntityInstance>(root).unwrap();
        for element in ["eye-element", "other-eye-element"] {
            let node = instance.bindings.elements[element].node;
            assert_eq!(app.world().get::<Transform>(node).unwrap().scale.y, height);
        }
        let camera = instance.camera;
        assert_eq!(
            app.world().get::<RenderTarget>(camera).unwrap().as_image(),
            Some(&image)
        );
        assert_eq!(app.world().get::<Camera>(camera).unwrap().order, -1);
        assert_eq!(app.world().get::<Msaa>(camera), Some(&Msaa::Off));
        for entity in std::iter::once(camera).chain(subtree(app.world(), root)) {
            let held = app.world().get::<RenderLayers>(entity).unwrap();
            assert_eq!(held, &RenderLayers::none().with(layer));
            assert!(!held.intersects(app.world().get::<RenderLayers>(main_camera).unwrap()));
        }
    }
    let camera_one = app.world().get::<EntityInstance>(one).unwrap().camera;
    let camera_two = app.world().get::<EntityInstance>(two).unwrap().camera;
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "one".into(),
            target: None,
        },
    );
    app.update();
    assert!(!app.world().get::<Camera>(camera_one).unwrap().is_active);
    assert!(app.world().get::<Camera>(camera_two).unwrap().is_active);
}

#[test]
fn config_is_per_face_and_preserves_the_default_camera_contract() {
    let mut app = app();
    let mut diffuse = arora_visuals::meta::glb_json_chunk(&primitive_face()).unwrap();
    for node in diffuse["nodes"].as_array_mut().unwrap() {
        node["extensions"]["RobotData"]["material"] = json!("lambert");
    }
    let diffuse = glb(diffuse);
    for face in ["one", "two"] {
        send(
            &mut app,
            FaceCommand::Load {
                face: face.into(),
                glb: diffuse.clone(),
            },
        );
    }
    let one = wait_loaded(&mut app, "one");
    let two = wait_loaded(&mut app, "two");
    let default_config = app.world().get::<FaceConfig>(two).unwrap();
    assert_eq!(default_config.background, Color::BLACK);
    assert_eq!(default_config.fit, Fit::Contain);
    assert_eq!(default_config.zoom, Vec2::ONE);
    assert_eq!(default_config.ambient, std::f32::consts::FRAC_PI_2);
    let configs = [
        FaceConfig {
            background: Color::srgb(0.7, 0.1, 0.2),
            fit: Fit::Cover,
            zoom: Vec2::splat(2.0),
            ambient: 0.5,
        },
        FaceConfig {
            background: Color::srgb(0.1, 0.2, 0.8),
            fit: Fit::Stretch,
            zoom: Vec2::new(1.0, 2.0),
            ambient: 2.0,
        },
    ];
    for (face, config) in ["one", "two"].into_iter().zip(&configs) {
        send(
            &mut app,
            FaceCommand::SetConfig {
                face: face.into(),
                config: config.clone(),
            },
        );
    }
    app.update();
    for ((root, config), expected_size) in [one, two]
        .into_iter()
        .zip(&configs)
        .zip([Vec2::ONE, Vec2::new(4.0, 1.0)])
    {
        let actual = app.world().get::<FaceConfig>(root).unwrap();
        assert_eq!(actual.background, config.background);
        assert_eq!(actual.fit, config.fit);
        assert_eq!(actual.zoom, config.zoom);
        assert_eq!(actual.ambient, config.ambient);
        let instance = app.world().get::<EntityInstance>(root).unwrap();
        let mesh = instance.bindings.elements["eye-element"].mesh.unwrap();
        let material = &app
            .world()
            .get::<MeshMaterial3d<StandardMaterial>>(mesh)
            .unwrap()
            .0;
        let blue = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(material)
            .unwrap()
            .base_color
            .to_linear()
            .blue;
        assert_eq!(blue, config.ambient / std::f32::consts::PI);
        let camera = instance.camera;
        let ClearColorConfig::Custom(background) =
            app.world().get::<Camera>(camera).unwrap().clear_color
        else {
            panic!("expected this face's background")
        };
        assert_eq!(background, config.background);
        let Projection::Orthographic(projection) = app.world().get::<Projection>(camera).unwrap()
        else {
            panic!("expected orthographic camera")
        };
        let ScalingMode::Fixed { width, height } = projection.scaling_mode else {
            panic!("expected fixed framing")
        };
        assert_eq!(Vec2::new(width, height), expected_size);
    }
}

#[test]
fn descendants_spawned_in_postupdate_are_layered_before_visibility() {
    #[derive(Component)]
    struct Late;
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let node = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .node;
    app.add_systems(
        PostUpdate,
        (move |mut commands: Commands, mut spawned: Local<bool>| {
            if !*spawned {
                let child = commands.spawn((ChildOf(node), Late)).id();
                commands.spawn((ChildOf(child), Late, Mesh3d(Handle::default())));
                *spawned = true;
            }
        })
        .before(ViewLayerSystems),
    );
    app.add_systems(
        PostUpdate,
        (|late: Query<&RenderLayers, With<Late>>| {
            assert_eq!(late.iter().count(), 2);
            for held in &late {
                assert_eq!(held, &RenderLayers::layer(12));
            }
        })
        .in_set(VisibilitySystems::CheckVisibility),
    );
    app.update();
}

#[test]
fn attaching_an_existing_subtree_preserves_view_masks_and_aids_and_stays_quiet() {
    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let branch = app.world_mut().spawn_empty().id();
    let mask = VIEW_LAYERS_FROM + 1;
    let mesh = app
        .world_mut()
        .spawn((ChildOf(branch), RenderLayers::layer(0).with(mask)))
        .id();
    let aid = app
        .world_mut()
        .spawn((
            ChildOf(branch),
            GizmoPart,
            Mesh3d(Handle::default()),
            RenderLayers::none().with(VIEW_LAYERS_FROM),
        ))
        .id();
    app.update();
    app.world_mut().entity_mut(branch).insert(ChildOf(root));
    app.update();
    assert_eq!(
        app.world().get::<RenderLayers>(branch),
        Some(&RenderLayers::layer(12))
    );
    assert_eq!(
        app.world().get::<RenderLayers>(mesh),
        Some(&RenderLayers::layer(12).with(mask))
    );
    assert_eq!(
        app.world().get::<RenderLayers>(aid),
        Some(&RenderLayers::none().with(VIEW_LAYERS_FROM))
    );
    let changed: Vec<_> = subtree(app.world(), root)
        .into_iter()
        .map(|entity| {
            (
                entity,
                app.world()
                    .entity(entity)
                    .get_ref::<RenderLayers>()
                    .unwrap()
                    .last_changed(),
            )
        })
        .collect();
    let state_changed = app
        .world()
        .entity(root)
        .get_ref::<FaceState>()
        .unwrap()
        .last_changed();
    for _ in 0..3 {
        app.update();
    }
    for (entity, before) in changed {
        assert_eq!(
            app.world()
                .entity(entity)
                .get_ref::<RenderLayers>()
                .unwrap()
                .last_changed(),
            before
        );
    }
    assert_eq!(
        app.world()
            .entity(root)
            .get_ref::<FaceState>()
            .unwrap()
            .last_changed(),
        state_changed
    );
}

#[test]
fn reserved_or_out_of_range_starts_fail_without_entities_or_bytes() {
    for first in [0, 1, VIEW_LAYERS_FROM, 64, 128, usize::MAX] {
        let mut app = app_with_first_layer(first);
        send(
            &mut app,
            FaceCommand::Load {
                face: "face".into(),
                glb: primitive_face(),
            },
        );
        app.update();
        assert!(app.world().resource::<Faces>().0.is_empty());
        assert_eq!(app.world().resource::<FaceAssets>().next, 0);
        assert_eq!(
            app.world_mut()
                .query::<&FaceState>()
                .iter(app.world())
                .count(),
            0
        );
        assert_eq!(
            app.world_mut().query::<&Camera>().iter(app.world()).count(),
            0
        );
        let events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<FaceEvent>>()
            .drain()
            .collect();
        assert!(
            matches!(events.as_slice(), [FaceEvent::LoadFailed { error, .. }] if error.contains("first_layer"))
        );
    }
}

#[test]
fn full_pool_rejects_new_faces_replaces_in_place_and_recycles_unloaded_layers() {
    let mut app = app_with_first_layer(VIEW_LAYERS_FROM - 2);
    for face in ["one", "two"] {
        send(
            &mut app,
            FaceCommand::Load {
                face: face.into(),
                glb: primitive_face(),
            },
        );
    }
    let one = wait_loaded(&mut app, "one");
    let two = wait_loaded(&mut app, "two");
    let paths: Vec<_> = [one, two]
        .into_iter()
        .map(|root| {
            app.world()
                .get::<EntityInstance>(root)
                .unwrap()
                .asset_path
                .clone()
        })
        .collect();
    let one_camera = app.world().get::<EntityInstance>(one).unwrap().camera;
    let layer_one = app.world().get::<FaceState>(one).unwrap().layer;
    let layer_two = app.world().get::<FaceState>(two).unwrap().layer;
    assert_eq!(
        (layer_one, layer_two),
        (VIEW_LAYERS_FROM - 2, VIEW_LAYERS_FROM - 1)
    );
    let stored = app.world().resource::<FaceAssets>().next;
    let entities = app.world().entities().len();
    send(
        &mut app,
        FaceCommand::Load {
            face: "overflow".into(),
            glb: primitive_face(),
        },
    );
    app.update();
    assert_eq!(app.world().entities().len(), entities);
    assert_eq!(app.world().resource::<FaceAssets>().next, stored);
    assert_eq!(app.world().resource::<Faces>().0.len(), 2);
    let events: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<FaceEvent>>()
        .drain()
        .collect();
    assert!(events.iter().any(|event| matches!(event, FaceEvent::LoadFailed { face, error } if face == "overflow" && error.contains("exhausted"))));
    send(
        &mut app,
        FaceCommand::Load {
            face: "one".into(),
            glb: primitive_face(),
        },
    );
    let replacement = wait_loaded(&mut app, "one");
    assert_ne!(replacement, one);
    assert!(app.world().get_entity(one).is_err());
    assert!(app.world().get_entity(one_camera).is_err());
    assert_eq!(
        app.world().get::<FaceState>(replacement).unwrap().layer,
        layer_one
    );
    assert!(app
        .world()
        .resource::<FaceAssets>()
        .dir
        .get_asset(Path::new(&paths[0]))
        .is_none());
    let stored = app.world().resource::<FaceAssets>().next;
    send(
        &mut app,
        FaceCommand::Load {
            face: "one".into(),
            glb: vec![],
        },
    );
    app.update();
    assert_eq!(app.world().resource::<Faces>().0["one"], replacement);
    assert_eq!(app.world().resource::<FaceAssets>().next, stored);
    let failed: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<FaceEvent>>()
        .drain()
        .filter(|event| matches!(event, FaceEvent::LoadFailed { .. }))
        .collect();
    assert!(
        matches!(failed.as_slice(), [FaceEvent::LoadFailed { face, error }] if face == "one" && error.contains("GLB"))
    );
    send(&mut app, FaceCommand::Unload { face: "two".into() });
    send(
        &mut app,
        FaceCommand::Load {
            face: "next".into(),
            glb: primitive_face(),
        },
    );
    let next = wait_loaded(&mut app, "next");
    assert_eq!(app.world().get::<FaceState>(next).unwrap().layer, layer_two);
    assert!(app
        .world()
        .resource::<FaceAssets>()
        .dir
        .get_asset(Path::new(&paths[1]))
        .is_none());
}

#[test]
fn failed_scene_loading_releases_the_last_layer_and_all_face_owned_state() {
    let mut app = app_with_first_layer(VIEW_LAYERS_FROM - 1);
    let mut invalid = arora_visuals::meta::glb_json_chunk(&primitive_face()).unwrap();
    invalid["scenes"][0]["nodes"] = json!([]);
    send(
        &mut app,
        FaceCommand::Load {
            face: "invalid".into(),
            glb: glb(invalid),
        },
    );
    let mut failed = false;
    for _ in 0..1000 {
        app.update();
        failed |= app
            .world_mut()
            .resource_mut::<Messages<FaceEvent>>()
            .drain()
            .any(|event| matches!(event, FaceEvent::LoadFailed { face, .. } if face == "invalid"));
        if failed {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(failed, "scene should fail indexing its absent nodes");
    assert_eq!(app.world().resource::<FaceAssets>().next, 1);
    assert!(app
        .world()
        .resource::<FaceAssets>()
        .dir
        .get_asset(Path::new("face-0.glb"))
        .is_none());
    assert!(app.world().resource::<Faces>().0.is_empty());
    assert_eq!(
        app.world_mut()
            .query::<&FaceState>()
            .iter(app.world())
            .count(),
        0
    );
    assert_eq!(
        app.world_mut().query::<&Camera>().iter(app.world()).count(),
        0
    );
    send(
        &mut app,
        FaceCommand::Load {
            face: "next".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "next");
    assert_eq!(
        app.world().get::<FaceState>(root).unwrap().layer,
        VIEW_LAYERS_FROM - 1
    );
}

#[test]
fn unchanged_composed_material_does_not_emit_modified_assets() {
    use bevy::asset::{AssetEvent, AssetId};
    use bevy::ecs::message::MessageCursor;

    fn modified(
        app: &App,
        cursor: &mut MessageCursor<AssetEvent<StandardMaterial>>,
        id: AssetId<StandardMaterial>,
    ) -> usize {
        cursor
            .read(
                app.world()
                    .resource::<Messages<AssetEvent<StandardMaterial>>>(),
            )
            .filter(|event| matches!(event, AssetEvent::Modified { id: changed } if *changed == id))
            .count()
    }

    let mut app = app();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let mesh = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .mesh
        .unwrap();
    let material = app
        .world()
        .get::<MeshMaterial3d<StandardMaterial>>(mesh)
        .unwrap()
        .0
        .clone();
    let mut cursor = MessageCursor::<AssetEvent<StandardMaterial>>::default();
    app.update();
    app.update();
    modified(&app, &mut cursor, material.id());
    let write = |app: &mut App, value| {
        send(
            app,
            FaceCommand::SetValue {
                face: "face".into(),
                target: "eye-element".into(),
                feature: Some("color".into()),
                value: FaceValue::Triple(value),
            },
        )
    };
    let color = [0.9, 0.1, 0.2];
    write(&mut app, color);
    app.update();
    app.update();
    assert!(
        modified(&app, &mut cursor, material.id()) > 0,
        "a changed color invalidates the real material"
    );
    write(&mut app, color);
    app.update();
    app.update();
    assert_eq!(
        modified(&app, &mut cursor, material.id()),
        0,
        "equal composed fields must not re-invalidate the asset"
    );
    app.world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .get_mut(&material)
        .unwrap()
        .base_color = Color::BLACK;
    app.update();
    app.update();
    modified(&app, &mut cursor, material.id());
    write(&mut app, color);
    app.update();
    app.update();
    assert!(
        modified(&app, &mut cursor, material.id()) > 0,
        "the same host value restores a material changed elsewhere"
    );
    let actual = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(&material)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!([actual.red, actual.green, actual.blue], color);
}
