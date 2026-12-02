# Face view example

This example generates a small primitive face in memory and draws it through
its own camera. It uses no device, behavior graph, network service or model
file. Click an element for the shared selection outline and move handles.
Press H to hold its changing eye height, R to release to the current host
value, or Escape to cancel a drag.

Run a native window on Linux with an installed X11 backend:

```sh
cargo run --locked -p vizij-face-layer --features view-example,bevy/x11 --example view
```

Build the same example for a page canvas with WebGPU:

```sh
cargo build --locked -p vizij-face-layer --target wasm32-unknown-unknown --features webgpu,view-example --example view
wasm-bindgen target/wasm32-unknown-unknown/debug/examples/view.wasm --out-dir crates/vizij-face-layer/examples/pkg --target web
```

Serve this examples directory with a static HTTP server and open `view.html`
in a browser with WebGPU. The HTML supplies `#face-canvas`; `Window::canvas`
selects it and `fit_canvas_to_parent` keeps it fitted to its sized parent.
Native builds ignore those two browser window fields. No backend is selected
by the layer's default features.

A host creates and owns its window, then sends
`FaceCommand::SetViewTarget { face, target: WindowRef::Primary }` (or
`WindowRef::Entity(window)` for a particular window). The face keeps its own
camera and render layer. `SetTarget { face, target: Some(image) }` switches
that same camera back to an image, and `SetTarget { face, target: None }`
deactivates either route. `FaceConfig` and host value writes apply to both.

Install `FaceLayerPlugin` before the engine's `AssetPlugin`, and
`FaceViewPlugin` after the engine plugins. The latter uses Bevy's default
picking input and the shared morph-aware pick, selection outline, transform
controls and hold semantics. It does not create windows or choose a backend.
Use the re-exported `view` resource/message types to integrate an inspector.
The host updates `Modifiers` and drains control events; the example shows
both. `FaceEvent::Loaded` confirms indexing. `view::InstanceReady` separately
reports a completed frame with `drawn: true`, or a shared bounded fallback
with `drawn: false`; the example never treats indexing as a rendered frame.
