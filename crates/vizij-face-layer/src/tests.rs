use super::*;
use bevy::asset::AssetMetaCheck;
use bevy::gltf::GltfPlugin;
use serde_json::json;

fn app() -> App {
    app_with_first_layer(12)
}

fn app_with_first_layer(first_layer: usize) -> App {
    let mut app = app_before_finish(first_layer);
    app.finish();
    app.cleanup();
    app
}

fn app_before_finish(first_layer: usize) -> App {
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

fn framing(app: &App, camera: Entity) -> Vec2 {
    let Projection::Orthographic(projection) = app.world().get::<Projection>(camera).unwrap()
    else {
        panic!("face camera must remain orthographic")
    };
    let ScalingMode::Fixed { width, height } = projection.scaling_mode else {
        panic!("face camera must retain fixed fitting")
    };
    Vec2::new(width, height)
}

#[test]
fn a_view_target_before_index_uses_its_own_window_and_refits_on_resize() {
    let mut app = app();
    app.world_mut().spawn((
        Window {
            resolution: (100, 100).into(),
            ..default()
        },
        PrimaryWindow,
    ));
    let window = app
        .world_mut()
        .spawn(Window {
            resolution: (1600, 400).into(),
            ..default()
        })
        .id();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "face".into(),
            target: WindowRef::Entity(window),
        },
    );
    // Intake before the asynchronous scene is indexed must not activate it.
    app.world_mut().run_system_cached(take_commands).unwrap();
    app.world_mut()
        .resource_mut::<Messages<FaceCommand>>()
        .clear();
    let root = app.world().resource::<Faces>().0["face"];
    let camera = app.world().get::<EntityInstance>(root).unwrap().camera;
    assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
    let root_after = wait_loaded(&mut app, "face");
    assert_eq!(root, root_after);
    assert!(
        matches!(app.world().get::<RenderTarget>(camera), Some(RenderTarget::Window(WindowRef::Entity(id))) if *id == window)
    );
    assert!(app.world().get::<Camera>(camera).unwrap().is_active);
    assert!(
        !app.world().get::<EntityInstance>(root).unwrap().ready,
        "indexing is not a GPU frame"
    );
    assert_eq!(framing(&app, camera), Vec2::new(8.0, 2.0));
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .resolution
        .set(400.0, 800.0);
    app.update();
    assert_eq!(framing(&app, camera), Vec2::new(4.0, 8.0));
    // The explicit window is independent of the primary one.
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "face".into(),
            target: WindowRef::Primary,
        },
    );
    app.update();
    assert_eq!(framing(&app, camera), Vec2::splat(4.0));
}

#[test]
fn view_image_and_none_switch_without_replacing_face_camera_config_or_values() {
    let mut app = app();
    app.world_mut().spawn((
        Window {
            resolution: (800, 400).into(),
            ..default()
        },
        PrimaryWindow,
    ));
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let camera = app.world().get::<EntityInstance>(root).unwrap().camera;
    let eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .node;
    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::new_target_texture(
            200,
            400,
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            None,
        ));
    send(
        &mut app,
        FaceCommand::SetConfig {
            face: "face".into(),
            config: FaceConfig {
                background: Color::srgb(0.2, 0.3, 0.4),
                zoom: Vec2::splat(2.0),
                ..default()
            },
        },
    );
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "face".into(),
            target: WindowRef::Primary,
        },
    );
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.12),
        },
    );
    app.update();
    assert_eq!(framing(&app, camera), Vec2::new(2.0, 1.0));
    assert_eq!(app.world().get::<Camera>(camera).unwrap().order, 0);
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: Some(image.clone()),
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<RenderTarget>(camera).unwrap().as_image(),
        Some(&image)
    );
    assert_eq!(framing(&app, camera), Vec2::new(2.0, 4.0));
    assert_eq!(app.world().get::<Camera>(camera).unwrap().order, -1);
    assert!(app.world().get::<Camera>(camera).unwrap().is_active);
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: None,
        },
    );
    app.update();
    assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
    assert!(matches!(
        app.world().get::<RenderTarget>(camera),
        Some(RenderTarget::None { .. })
    ));
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "face".into(),
            target: WindowRef::Primary,
        },
    );
    app.update();
    assert!(app.world().get::<Camera>(camera).unwrap().is_active);
    assert_eq!(app.world().resource::<Faces>().0["face"], root);
    assert_eq!(
        app.world().get::<EntityInstance>(root).unwrap().camera,
        camera
    );
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.12);
    assert_eq!(
        app.world().get::<FaceConfig>(root).unwrap().zoom,
        Vec2::splat(2.0)
    );
    assert_eq!(
        app.world().get::<RenderLayers>(camera),
        Some(&RenderLayers::none().with(12))
    );
}

fn interaction_app() -> App {
    let mut app = app_before_finish(12);
    app.add_plugins((
        bevy::input::InputPlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..default()
        },
        bevy::picking::DefaultPickingPlugins,
        bevy::camera::CameraPlugin,
    ))
    .init_asset::<bevy::shader::Shader>()
    .init_resource::<bevy::render::texture::ManualTextureViews>()
    .add_systems(
        PostUpdate,
        bevy::render::camera::camera_system.in_set(bevy::camera::CameraUpdateSystems),
    )
    .add_plugins(FaceViewPlugin);
    app.finish();
    app.cleanup();
    app
}

#[test]
fn shared_view_controls_and_selection_stay_scoped_and_leave_image_output_clean() {
    use arora_visuals::outline::OutlineView;
    use arora_visuals::transform_gizmo::TransformGizmo;
    use arora_visuals::view_layer::ViewLayers;
    use view::*;
    let mut app = interaction_app();
    let window = app
        .world_mut()
        .spawn((Window::default(), PrimaryWindow))
        .id();
    for face in ["one", "two"] {
        send(
            &mut app,
            FaceCommand::Load {
                face: face.into(),
                glb: primitive_face(),
            },
        );
        send(
            &mut app,
            FaceCommand::SetViewTarget {
                face: face.into(),
                target: WindowRef::Entity(window),
            },
        );
    }
    let one = wait_loaded(&mut app, "one");
    let two = wait_loaded(&mut app, "two");
    let camera_one = app.world().get::<EntityInstance>(one).unwrap().camera;
    let camera_two = app.world().get::<EntityInstance>(two).unwrap().camera;
    assert_eq!(app.world().get::<ControlView>(camera_one).unwrap().0, "one");
    assert_eq!(app.world().get::<ControlView>(camera_two).unwrap().0, "two");
    assert!(app
        .world()
        .get::<arora_visuals::drawn::Warming>(camera_one)
        .is_some());
    assert!(
        !app.world().get::<EntityInstance>(one).unwrap().ready,
        "headless indexing cannot claim a completed GPU frame"
    );
    app.world_mut()
        .resource_mut::<Selections>()
        .0
        .insert("one".into(), vec![Selection::of("eye-element")]);
    app.world_mut()
        .resource_mut::<ControlCommands>()
        .0
        .push(ControlCommand::Add {
            key: "eye-control".into(),
            control: Control::Transform {
                target: Target::Element {
                    instance: "one".into(),
                    id: "eye-element".into(),
                },
                modes: Some(vec![Mode::Translate]),
                local: true,
                colors: None,
                ring_colors: None,
                ring_axes: None,
                size: None,
                face_viewer: false,
            },
        });
    app.update();
    let gizmo = app
        .world()
        .resource::<Controls>()
        .gizmo("eye-control")
        .expect("shared control placed on indexed face");
    assert_eq!(
        app.world().get::<TransformGizmo>(gizmo).unwrap().camera,
        camera_one
    );
    let layers_one = *app.world().get::<ViewLayers>(camera_one).unwrap();
    let layers_two = *app.world().get::<ViewLayers>(camera_two).unwrap();
    let mesh_one = app
        .world()
        .get::<EntityInstance>(one)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .mesh
        .unwrap();
    let mesh_two = app
        .world()
        .get::<EntityInstance>(two)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .mesh
        .unwrap();
    assert!(app
        .world()
        .get::<RenderLayers>(mesh_one)
        .unwrap()
        .iter()
        .any(|layer| layer == layers_one.mask));
    assert!(!app
        .world()
        .get::<RenderLayers>(mesh_one)
        .unwrap()
        .iter()
        .any(|layer| layer == layers_two.mask));
    assert!(!app
        .world()
        .get::<RenderLayers>(mesh_two)
        .unwrap()
        .iter()
        .any(|layer| layer == layers_one.mask));
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "one".into(),
            target: None,
        },
    );
    app.update();
    assert!(app.world().get::<ControlView>(camera_one).is_none());
    assert!(app.world().get::<OutlineView>(camera_one).is_none());
    assert_eq!(
        app.world().get::<RenderLayers>(camera_one),
        Some(&RenderLayers::none().with(12))
    );
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "one".into(),
            target: WindowRef::Entity(window),
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<TransformGizmo>(gizmo).unwrap().camera,
        camera_one
    );
    assert!(app
        .world()
        .get::<RenderLayers>(camera_one)
        .unwrap()
        .iter()
        .any(|layer| layer == layers_one.aids));
    send(&mut app, FaceCommand::Unload { face: "one".into() });
    app.update();
    assert!(app
        .world()
        .resource::<Controls>()
        .gizmo("eye-control")
        .is_none());
    assert!(!app.world().resource::<Selections>().0.contains_key("one"));
    assert!(app.world().get_entity(camera_one).is_err());
    assert!(app.world().get_entity(camera_two).is_ok());
}

#[test]
fn shared_holds_keep_actual_components_and_release_the_latest_host_values() {
    use view::{HoldTarget, Holds};
    let mut app = app();
    app.init_resource::<Holds>();
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "face".into(),
            target: WindowRef::Primary,
        },
    );
    let root = wait_loaded(&mut app, "face");
    let instance = app.world().get::<EntityInstance>(root).unwrap();
    let eye = instance.bindings.elements["eye-element"].node;
    let backdrop = instance.bindings.elements["backdrop-element"].mesh.unwrap();
    app.world_mut().resource_mut::<Holds>().hold(
        "face",
        vec![
            HoldTarget {
                animatable: "eye-height".into(),
                component: None,
            },
            HoldTarget {
                animatable: "backdrop-color".into(),
                component: Some(1),
            },
        ],
    );
    // A real element edit changes what the held color component must keep.
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "backdrop-element".into(),
            feature: Some("fillColor.g".into()),
            value: FaceValue::Scalar(0.65),
        },
    );
    app.update();
    for value in [0.2, 0.3] {
        send(
            &mut app,
            FaceCommand::SetValue {
                face: "face".into(),
                target: "eye-height".into(),
                feature: None,
                value: FaceValue::Scalar(value),
            },
        );
        send(
            &mut app,
            FaceCommand::SetValue {
                face: "face".into(),
                target: "backdrop-color".into(),
                feature: None,
                value: FaceValue::Triple([value, 0.9, 0.7]),
            },
        );
        app.update();
        assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.5);
    }
    let material = app
        .world()
        .get::<MeshMaterial3d<StandardMaterial>>(backdrop)
        .unwrap()
        .0
        .clone();
    let color = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(&material)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!([color.red, color.green, color.blue], [0.3, 0.65, 0.7]);
    app.world_mut()
        .resource_mut::<Holds>()
        .release("face", None);
    app.update(); // No new value command: release reveals the latest host input.
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.3);
    let color = app
        .world()
        .resource::<Assets<StandardMaterial>>()
        .get(&material)
        .unwrap()
        .base_color
        .to_linear();
    assert_eq!([color.red, color.green, color.blue], [0.3, 0.9, 0.7]);
    assert!(app
        .world()
        .get::<FaceState>(root)
        .unwrap()
        .held_pending
        .is_empty());
    app.world_mut()
        .resource_mut::<Holds>()
        .hold("face", vec!["eye-height".parse().unwrap()]);
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: None,
        },
    );
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.4),
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<Transform>(eye).unwrap().scale.y,
        0.4,
        "image/None route retains its original write semantics"
    );
    send(
        &mut app,
        FaceCommand::Unload {
            face: "face".into(),
        },
    );
    app.update();
    assert!(app.world().resource::<Holds>().of("face").is_none());
}

#[test]
fn shared_picking_uses_the_view_window_and_excludes_the_same_face_in_an_image() {
    use bevy::picking::backend::HitData;
    use bevy::picking::events::{Pointer, PointerPress, PointerRelease};
    use bevy::picking::pointer::{Location, PointerButton, PointerId};
    let mut app = interaction_app();
    let window = app
        .world_mut()
        .spawn((
            Window {
                resolution: (800, 400).into(),
                ..default()
            },
            PrimaryWindow,
        ))
        .id();
    let other_window = app.world_mut().spawn(Window::default()).id();
    for face in ["view", "image"] {
        send(
            &mut app,
            FaceCommand::Load {
                face: face.into(),
                glb: primitive_face(),
            },
        );
    }
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "view".into(),
            target: WindowRef::Entity(window),
        },
    );
    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::new_target_texture(
            800,
            400,
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            None,
        ));
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "image".into(),
            target: Some(image),
        },
    );
    let root = wait_loaded(&mut app, "view");
    let image_root = wait_loaded(&mut app, "image");
    app.update();
    let instance = app.world().get::<EntityInstance>(root).unwrap();
    let camera = instance.camera;
    let node = instance.bindings.elements["eye-element"].node;
    let point = app
        .world()
        .get::<GlobalTransform>(node)
        .unwrap()
        .translation();
    let position = app
        .world()
        .get::<Camera>(camera)
        .unwrap()
        .world_to_viewport(app.world().get::<GlobalTransform>(camera).unwrap(), point)
        .unwrap();
    let click = |app: &mut App, window| {
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: bevy::camera::NormalizedRenderTarget::Window(
                    WindowRef::Entity(window).normalize(None).unwrap(),
                ),
                position,
            },
        );
        app.world_mut().trigger(PointerPress {
            entity: window,
            pointer: pointer.clone(),
            button: PointerButton::Primary,
            hit: HitData::new(camera, 0.0, None, None),
            count: 1,
        });
        app.world_mut().trigger(PointerRelease {
            entity: window,
            pointer,
            button: PointerButton::Primary,
            hit: HitData::new(camera, 0.0, None, None),
        });
    };
    click(&mut app, window);
    assert_eq!(
        app.world().resource::<Messages<view::Picked>>().len(),
        0,
        "indexing alone does not open shared picking"
    );
    // Model the DrawnPlugin's terminal readiness state for this CPU-only
    // interaction test. No GPU or real-window readiness is claimed here.
    for root in [root, image_root] {
        app.world_mut()
            .get_mut::<EntityInstance>(root)
            .unwrap()
            .ready = true;
    }
    click(&mut app, other_window);
    assert_eq!(app.world().resource::<Messages<view::Picked>>().len(), 0);
    click(&mut app, window);
    let picks: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<view::Picked>>()
        .drain()
        .collect();
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].instance, root);
    assert_eq!(picks[0].instance_id, "view");
    assert_eq!(picks[0].element_id.as_deref(), Some("eye-element"));
}

#[test]
fn the_image_api_preserves_host_camera_overrides_and_does_not_resolve_host_holds_twice() {
    use arora_visuals::outline::{OutlineSamples, OutlineView};
    use view::{ControlView, Holds, Selection, Selections};
    let mut app = interaction_app();
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    send(
        &mut app,
        FaceCommand::Load {
            face: "face".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "face");
    let camera = app.world().get::<EntityInstance>(root).unwrap().camera;
    let eye = app
        .world()
        .get::<EntityInstance>(root)
        .unwrap()
        .bindings
        .elements["eye-element"]
        .node;
    // The device adapter can replace the layer camera with its own window
    // camera and resolve holds before writing image-route FaceCommands.
    app.world_mut().entity_mut(camera).insert((
        RenderTarget::Window(WindowRef::Primary),
        ControlView("host-view".into()),
        OutlineView {
            colour: Color::WHITE,
            width: 7.0,
            fill: 0.4,
            samples: OutlineSamples::Reduced,
        },
        Msaa::Sample4,
    ));
    app.world_mut().get_mut::<Camera>(camera).unwrap().order = 37;
    app.world_mut()
        .get_mut::<EntityInstance>(root)
        .unwrap()
        .ready = true;
    app.world_mut()
        .resource_mut::<Holds>()
        .hold("face", vec!["eye-height".parse().unwrap()]);
    app.world_mut()
        .resource_mut::<Selections>()
        .0
        .insert("face".into(), vec![Selection::of("eye-element")]);
    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::new_target_texture(
            400,
            200,
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            None,
        ));
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: Some(image),
        },
    );
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "face".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.17),
        },
    );
    app.update();
    assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.17);
    assert_eq!(
        app.world().get::<ControlView>(camera).unwrap().0,
        "host-view"
    );
    assert_eq!(app.world().get::<OutlineView>(camera).unwrap().width, 7.0);
    assert_eq!(app.world().get::<Camera>(camera).unwrap().order, 37);
    assert_eq!(app.world().get::<Msaa>(camera), Some(&Msaa::Sample4));
    assert!(app.world().get::<EntityInstance>(root).unwrap().ready);
    assert!(!app.world().get::<FaceState>(root).unwrap().view_used);
    send(
        &mut app,
        FaceCommand::SetTarget {
            face: "face".into(),
            target: None,
        },
    );
    app.update();
    assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
    assert_eq!(
        app.world().get::<ControlView>(camera).unwrap().0,
        "host-view"
    );
    assert_eq!(app.world().get::<OutlineView>(camera).unwrap().width, 7.0);
    assert_eq!(app.world().get::<Camera>(camera).unwrap().order, 37);
    send(
        &mut app,
        FaceCommand::Unload {
            face: "face".into(),
        },
    );
    app.update();
    assert!(
        app.world().resource::<Holds>().of("face").is_some(),
        "legacy shared state belongs to its host"
    );
    assert!(app.world().resource::<Selections>().0.contains_key("face"));
}

#[test]
fn a_failed_view_load_clears_only_its_own_interaction_state_before_same_id_retry() {
    use view::{Holds, Selection, Selections};
    for view_target in [false, true] {
        let mut app = app_with_first_layer(VIEW_LAYERS_FROM - 1);
        app.init_resource::<Holds>().init_resource::<Selections>();
        let mut invalid = arora_visuals::meta::glb_json_chunk(&primitive_face()).unwrap();
        invalid["scenes"][0]["nodes"] = json!([]);
        send(
            &mut app,
            FaceCommand::Load {
                face: "retry".into(),
                glb: glb(invalid),
            },
        );
        if view_target {
            send(
                &mut app,
                FaceCommand::SetViewTarget {
                    face: "retry".into(),
                    target: WindowRef::Primary,
                },
            );
        }
        app.world_mut()
            .resource_mut::<Holds>()
            .hold("retry", vec!["eye-height".parse().unwrap()]);
        app.world_mut()
            .resource_mut::<Selections>()
            .0
            .insert("retry".into(), vec![Selection::of("eye-element")]);
        let mut failed = false;
        for _ in 0..1000 {
            app.update();
            failed |= app
                .world_mut()
                .resource_mut::<Messages<FaceEvent>>()
                .drain()
                .any(
                    |event| matches!(event, FaceEvent::LoadFailed { face, .. } if face == "retry"),
                );
            if failed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            failed,
            "real scene indexing must reject the absent declared nodes"
        );
        assert!(!app.world().resource::<Faces>().0.contains_key("retry"));
        assert_eq!(
            app.world().resource::<Holds>().of("retry").is_none(),
            view_target
        );
        assert_eq!(
            !app.world().resource::<Selections>().0.contains_key("retry"),
            view_target
        );
        // There is no root left for a later Unload to clean. Terminal cleanup
        // must already have happened for the explicitly opted-in view.
        send(
            &mut app,
            FaceCommand::Unload {
                face: "retry".into(),
            },
        );
        app.update();
        send(
            &mut app,
            FaceCommand::Load {
                face: "retry".into(),
                glb: primitive_face(),
            },
        );
        if view_target {
            send(
                &mut app,
                FaceCommand::SetViewTarget {
                    face: "retry".into(),
                    target: WindowRef::Primary,
                },
            );
        }
        send(
            &mut app,
            FaceCommand::SetValue {
                face: "retry".into(),
                target: "eye-height".into(),
                feature: None,
                value: FaceValue::Scalar(0.22),
            },
        );
        let root = wait_loaded(&mut app, "retry");
        let eye = app
            .world()
            .get::<EntityInstance>(root)
            .unwrap()
            .bindings
            .elements["eye-element"]
            .node;
        assert_eq!(app.world().get::<Transform>(eye).unwrap().scale.y, 0.22);
        assert_eq!(
            app.world().get::<FaceState>(root).unwrap().layer,
            VIEW_LAYERS_FROM - 1
        );
        assert_eq!(
            !app.world().resource::<Selections>().0.contains_key("retry"),
            view_target
        );
    }
}

#[test]
fn an_explicit_view_unload_clears_the_actual_instance_id_after_host_adoption() {
    use view::{Holds, Selection, Selections};
    let mut app = app();
    app.init_resource::<Holds>().init_resource::<Selections>();
    send(
        &mut app,
        FaceCommand::Load {
            face: "load-id".into(),
            glb: primitive_face(),
        },
    );
    let root = wait_loaded(&mut app, "load-id");
    // A host can adopt the indexed layer root under its public instance id,
    // while FaceCommand continues to address its original render/load id.
    let mut adopted = app
        .world_mut()
        .entity_mut(root)
        .take::<EntityInstance>()
        .unwrap();
    let eye = adopted.bindings.elements["eye-element"].node;
    let camera = adopted.camera;
    adopted.id = "public-id".into();
    app.world_mut().entity_mut(root).insert(adopted);
    send(
        &mut app,
        FaceCommand::SetViewTarget {
            face: "load-id".into(),
            target: WindowRef::Primary,
        },
    );
    app.world_mut()
        .resource_mut::<Holds>()
        .hold("public-id", vec!["eye-height".parse().unwrap()]);
    app.world_mut()
        .resource_mut::<Selections>()
        .0
        .insert("public-id".into(), vec![Selection::of("eye-element")]);
    send(
        &mut app,
        FaceCommand::SetValue {
            face: "load-id".into(),
            target: "eye-height".into(),
            feature: None,
            value: FaceValue::Scalar(0.14),
        },
    );
    app.update();
    assert_eq!(
        app.world().get::<Transform>(eye).unwrap().scale.y,
        0.5,
        "holds resolve under the actual public instance id"
    );
    send(
        &mut app,
        FaceCommand::Unload {
            face: "load-id".into(),
        },
    );
    app.update();
    assert!(app.world().resource::<Holds>().of("public-id").is_none());
    assert!(!app
        .world()
        .resource::<Selections>()
        .0
        .contains_key("public-id"));
    assert!(app.world().get_entity(root).is_err());
    assert!(app.world().get_entity(camera).is_err());
    assert!(!app.world().resource::<Faces>().0.contains_key("load-id"));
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
