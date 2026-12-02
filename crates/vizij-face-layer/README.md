# Render-only face layer

`vizij-face-layer` draws a GLB face from its `RobotData`, into an image a host
owns. The host sends `FaceCommand` messages to load, unload, set values, choose
a target and set the face's background, fit, zoom and ambient intensity. The
layer reports `FaceEvent::Loaded` once its scene is indexed, or `LoadFailed`
when metadata or scene loading fails. Loaded confirms indexed content; it does
not claim that a GPU frame has been drawn. It interprets no behavior graph.

Install the plugin **before `AssetPlugin`**, so its distinct `vizij-face://`
in-memory source is included when Bevy constructs the asset server. Other
in-memory sources can be registered on the same app independently:

```rust,no_run
use bevy::prelude::*;
use vizij_face_layer::{FaceCommand, FaceLayerPlugin, FaceValue};

let mut app = App::new();
app.add_plugins(FaceLayerPlugin { first_layer: 12 });
app.add_plugins(DefaultPlugins);
// Send a Load with the face's GLB bytes, then SetTarget with the image.
app.world_mut().write_message(FaceCommand::SetValue {
    face: "face".into(),
    target: "eye-height".into(),
    feature: None,
    value: FaceValue::Scalar(0.5),
});
```

Each face has its own camera, image target, config and content layer. The
host chooses `first_layer` in `2..VIEW_LAYERS_FROM` and reserves that entire
remaining content pool exclusively for faces. The current shared view-layer
boundary is 31: scene content uses layers 0 and 1, faces use the chosen start
through layer 30, and view aids and selection masks use layers 31 upward.
Loading faces hold a slot too. An invalid start or exhausted pool reports
`LoadFailed` before allocating a scene or storing bytes; unloading or a failed
scene releases its slot, and replacing a face reuses its slot. New descendants
receive their face's content layer before visibility checks; existing view
mask and aid layers keep their ownership.

A camera is inactive
until its scene is indexed and it has an image target. Its order is -1, so its
image is drawn before a host camera at order 0 samples that image. Faces use
Z-up coordinates, an XY face plane and an orthographic camera looking down
-Z, with double-sided materials and ambient light composed into unlit colors.
The default background is black, the fit contains the authored bounds, zoom is
one on each axis and ambient intensity is pi/2. Face cameras use no MSAA.

Commands sent in `First` or `PreUpdate` reach the layer in the same frame.
A host emitting commands in `Update` orders its writer before
`FaceLayerSystems`, and a state reader after that set. This ordering also
keeps a host that redraws only on change from leaving a write for another
frame it has not requested.

Values address an animatable id, or an element id plus a feature such as
`translation.x`, `rotation.p`, `color`, or a morph target's name. A generated
ellipse or rectangle also accepts its authored `width`, `height`,
`fillColor` (whole or per channel), and `fillOpacity` names. One
animatable can drive several elements. Writes arriving while the GLB loads
wait for its scene; a landed value persists until the next write. An unload
releases the scene, camera and in-memory GLB. No target pixels are read back.

A JSON-only GLB can describe groups, ellipses and rectangles through
`RobotData` without mesh buffers. Their geometry is generated from their
features. Feature-only transforms fill in missing glTF transform fields.
Generated primitives use the shared view's geometry convention: a circle of
radius 1 or a 1-by-1 rectangle, with authored width and height as its X/Y node
scale. Per-axis features may reference a compound value or its scalar
components, and bind through the same shared asset metadata.

Neither backend is enabled by default. The host enables `webgpu` or `webgl2`
and supplies its engine plugins. Workspaces linking this layer choose their
own Bevy renderer patch, since Cargo patches apply at the consuming workspace.
