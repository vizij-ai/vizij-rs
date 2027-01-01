//! The browser module: the view and the Vizij's Arora in one wasm module, one
//! App per page, Vizijs as viewports. A Vizij is what the authoring app
//! exports — a GLB carrying a rig, its graphs and programs; a face, most often.
//!
//! JavaScript [`mount`]s the page's canvas once — one Bevy [`App`] for the
//! page's lifetime — then [`load`]s a Vizij into each instance it shows: an
//! id of the page's own, never rewritten, which every call about that face
//! and every event from it carries. Each is a device of its own
//! ([`VizijRuntime`]), JS-paced (the page calls `step(dt)` each frame, or
//! hands the device its own `run` loop), drawn by the App into the rectangle
//! of the canvas the page [`place`]s it in. The view reads each device's pose
//! on its own frame, so a step's writes draw one frame later. The page owns
//! the pacing: Bevy's frames run on `requestAnimationFrame`, which a hidden
//! tab halts, while a device under `run` keeps stepping on its timer. A
//! Vizij's device keeps no time until the Vizij is first drawn (its `ready`
//! event): its steps carry the page's changes at a zero dt, and its time
//! starts at that frame, so the face's springs, programs and animations
//! start from rest where the page first shows them.
//!
//! **The App speaks to the page through one handler** ([`set_event_handler`]):
//! each event an object whose `type` names it ([`VizijEvent`]). A load is
//! answered by `loaded` or `loadFailed`, an instance's loads in the order
//! they were asked for; a loaded face is `ready` once drawn; a click is a
//! `pick`; a face's safe area moving is a `safeArea`; where elements and
//! controls stand is an `overlay`; a drag on a control is a `control`, and a
//! press on one with another button a `controlPress`. Nothing is polled.
//!
//! Values cross the boundary as JSON in the Arora `Value` vocabulary
//! (`{"f32": 0.75}`), calls as Arora `Call`s, and a task run as the run
//! handle every Arora client is given (`{ run, status, feedback, result,
//! update }`); the wrapper package `@vizij/runtime` types them.
//!
//! What the App holds is reachable only through this module's statics: on
//! the web `App::run` hands the App to winit and returns at once, so the
//! page's requests travel as [`ViewEvent`]s and the App's answers reach the
//! page's handler from a system at the end of each frame.
//!
//! An authoring page edits what it shows through the same channel: it
//! selects elements ([`set_selection`]), holds rig outputs against the
//! device ([`VizijRuntime::hold`]), writes an element's feature in place
//! ([`set_value`]), and reloads a structurally edited Vizij from its
//! exported bytes with [`load`] under the same instance, whose previous
//! scene draws until the new one is ready. It holds the store keys it edits
//! — rig inputs, pose weights, a program's inputs — at the values it writes,
//! against the Vizij's own behavior, with [`VizijRuntime::hold_keys`]: the
//! page and the device share the module, so the holds are the device's
//! interpreter's, reached from the page.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use arora_types::call::Call;
use arora_types::data::Key;
use arora_web::AroraWeb;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use futures::channel::oneshot;
use futures::future::{self, Either};
use uuid::Uuid;
use vizij_api_core::Value;
use vizij_arora_behavior::{
    encode_edit_call, encode_load_call, parse_spec, parse_spec_diff, KeyHolds,
};
use vizij_arora_hal::RigHal;
use vizij_arora_host::{ChannelKeys, ProgramSelect};
use vizij_arora_store::BlackboardStore;
use wasm_bindgen::prelude::*;

use crate::face::{self, FaceConfig, LoadedFace};
use crate::view::hold::HoldTarget;
use crate::view::meta::FaceMeta;
use crate::view::{
    self, ControlEvents, ControlPresses, FaceAssets, FaceEvent, FaceView, Fit, HeldModifiers,
    Picked, SafeAreas, ToneMapping, ViewEvent, ViewEvents, ViewOptions,
};

/// The mounted page: the way into the App.
struct Page {
    events: Sender<ViewEvent>,
    /// The modifier keys the page last said were held, for the App's next
    /// frame to take.
    modifiers: HeldModifiers,
}

thread_local! {
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
    /// The `run`s waiting for their Vizij to be drawn, by instance: the
    /// App's report starts each once its Vizij is ready.
    static DRAWN: RefCell<Vec<(String, oneshot::Sender<()>)>> = const { RefCell::new(Vec::new()) };
    /// Where the App's events go: the page's handler.
    static HANDLER: RefCell<Option<js_sys::Function>> = const { RefCell::new(None) };
    /// The keys of the loads not yet answered, per instance, oldest first:
    /// the view answers an instance's loads in order, so each answer takes
    /// the oldest.
    static KEYS: RefCell<HashMap<String, VecDeque<Option<String>>>> = RefCell::new(HashMap::new());
    /// Each instance's safe area as last sent, so a `safeArea` event goes
    /// out only when one moves, appears or goes.
    static AREAS: RefCell<HashMap<String, [f32; 4]>> = RefCell::new(HashMap::new());
    /// Whether the next report sends the state the page hears only as
    /// events — the overlay and every safe area — as it stands, changed or
    /// not: set by a new handler ([`set_event_handler`]), which would
    /// otherwise not hear it until something moved.
    static SNAPSHOT: Cell<bool> = const { Cell::new(false) };
}

/// The Vizijs that are ready, each with the moment of the frame that first
/// reported it so: when each device's time starts ([`VizijRuntime::step`]).
static READY: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

/// An event for the page, serialised as the object its handler receives.
/// Where a concept is shared with the robot scene's host (`@semio/scene`),
/// the event has the scene's name and fields: `loaded`, `loadFailed`,
/// `ready`, `pick`, `overlay`, `control` and `controlPress`.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum VizijEvent<'a> {
    /// A Vizij loaded whole into its instance: its scene is indexed, its
    /// device built. It draws in its place once `ready`; the face it
    /// replaces draws until then.
    Loaded {
        instance: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<&'a str>,
        elements: Vec<ElementInfo<'a>>,
    },
    /// A load that did not finish, and why: its scene failed to load, a
    /// later load into the same instance replaced it, or the instance was
    /// unloaded. Whatever the instance showed before still shows.
    LoadFailed {
        instance: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<&'a str>,
        error: &'a str,
    },
    /// The Vizij draws in its place from this frame; `drawn` is false when
    /// readiness gave up waiting to see every visible mesh drawn.
    Ready { instance: &'a str, drawn: bool },
    /// A click on a Vizij: the element under it, or `null` for a miss.
    Pick {
        instance: &'a str,
        element: Option<&'a str>,
    },
    /// Where the Vizij's safe area lies on the canvas now, or `null` when it
    /// has none.
    SafeArea {
        instance: &'a str,
        area: Option<Area>,
    },
    /// What the page needs to draw labels and tooltips over the faces this
    /// frame: element and control boxes on screen, and the control the
    /// pointer has. Sent each frame it changed.
    Overlay(&'a arora_visuals::overlay::OverlayFrame),
    /// A drag on a control: what it asks for. Nothing has moved; the page
    /// writes the change if it wants it. Each drag closes exactly once, with
    /// `end` or `cancel`, and every event of it carries its `gesture` and the
    /// modifiers the page last said were held ([`set_modifiers`]).
    Control(&'a arora_visuals::control::ControlEvent),
    /// A press with a button other than the primary on a control, which the
    /// page acts on as it likes.
    ControlPress(&'a arora_visuals::control::ControlPress),
}

/// An element as the page sees it: its id, which writes, picks and the
/// selection name it by, and what its author called it (`""` where unnamed).
#[derive(serde::Serialize)]
struct ElementInfo<'a> {
    id: &'a str,
    name: &'a str,
}

/// A rectangle of the canvas, in CSS pixels from its top-left corner.
#[derive(serde::Serialize)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

/// Hand `event` to the page's handler, if it has set one. A throwing
/// handler is the page's error; it does not stop the frame.
fn emit(event: &VizijEvent) {
    // Cloned out, so a handler that sets another handler finds it free.
    let Some(handler) = HANDLER.with(|h| h.borrow().clone()) else {
        return;
    };
    let Ok(value) = to_js(event) else {
        return;
    };
    if let Err(e) = handler.call1(&JsValue::NULL, &value) {
        log::error!("the page's event handler threw: {e:?}");
    }
}

/// The oldest unanswered load's key under `instance`, taken.
fn answered_key(instance: &str) -> Option<String> {
    KEYS.with(|keys| {
        let mut keys = keys.borrow_mut();
        let queue = keys.get_mut(instance)?;
        let key = queue.pop_front().flatten();
        if queue.is_empty() {
            keys.remove(instance);
        }
        key
    })
}

/// The App's report to the page, in `Last`, after every system that changes
/// what it reports — the overlay is published in `PostUpdate` — so all of a
/// frame reaches the page with that frame: which Vizijs are ready (for their
/// devices' time), then, to the page's handler, the answers to loads and the
/// readiness the view reported, the drags and presses on controls, the
/// overlay when it changed, the safe areas that moved, and the clicks on
/// Vizijs. A Vizij being reloaded is not ready until its new scene is.
///
/// The drags and presses are drained here, and the clicks kept to the
/// page's own Vizijs: the shared layer leaves both to the host that embeds
/// the others, which this module is.
#[allow(clippy::too_many_arguments)]
fn report(
    faces: Query<&view::EntityInstance, Without<view::Superseded>>,
    shown: Query<(), With<view::Face>>,
    mut told: MessageReader<FaceEvent>,
    mut picks: MessageReader<Picked>,
    mut controls: ResMut<ControlEvents>,
    mut presses: ResMut<ControlPresses>,
    areas: Res<SafeAreas>,
    overlay: Res<view::Overlay>,
) {
    if let Ok(mut ready) = READY.lock() {
        let now = Instant::now();
        let before = std::mem::take(&mut *ready);
        ready.extend(faces.iter().filter(|face| face.ready).map(|face| {
            let since = before
                .iter()
                .find(|(id, _)| *id == face.id)
                .map_or(now, |(_, since)| *since);
            (face.id.clone(), since)
        }));
        // Start the runs whose Vizij this frame draws; drop those nobody
        // awaits any more.
        DRAWN.with(|drawn| {
            let waiting = std::mem::take(&mut *drawn.borrow_mut());
            let (start, wait): (Vec<_>, Vec<_>) = waiting
                .into_iter()
                .filter(|(_, run)| !run.is_canceled())
                .partition(|(id, _)| ready.iter().any(|(ready, _)| ready == id));
            *drawn.borrow_mut() = wait;
            for (_, run) in start {
                let _ = run.send(());
            }
        });
    }
    // Read every frame, as a message lives two frames; an answer's key is
    // taken whether or not the page listens, so the queue stays in step.
    for event in told.read() {
        match event {
            FaceEvent::Loaded { face_id, elements } => {
                let key = answered_key(face_id);
                emit(&VizijEvent::Loaded {
                    instance: face_id,
                    key: key.as_deref(),
                    elements: elements
                        .iter()
                        .map(|(id, name)| ElementInfo { id, name })
                        .collect(),
                });
            }
            FaceEvent::LoadFailed { face_id, error } => {
                let key = answered_key(face_id);
                emit(&VizijEvent::LoadFailed {
                    instance: face_id,
                    key: key.as_deref(),
                    error,
                });
            }
            FaceEvent::Ready { face_id, drawn } => emit(&VizijEvent::Ready {
                instance: face_id,
                drawn: *drawn,
            }),
        }
    }
    // Drained either way, so a page that sets its handler late does not get
    // a backlog, and one with no driver keeps none.
    for event in std::mem::take(&mut controls.0) {
        emit(&VizijEvent::Control(&event));
    }
    for press in std::mem::take(&mut presses.0) {
        emit(&VizijEvent::ControlPress(&press));
    }
    let snapshot = SNAPSHOT.with(|snapshot| snapshot.replace(false));
    if snapshot || overlay.is_changed() {
        emit(&VizijEvent::Overlay(&overlay.0));
    }
    report_safe_areas(&areas, snapshot);
    // Read either way, so a page that sets its handler late does not get a
    // backlog. A pick on an instance that is not a Vizij is another
    // consumer's sharing the App.
    let picks: Vec<Picked> = picks
        .read()
        .filter(|pick| shown.contains(pick.instance))
        .cloned()
        .collect();
    for pick in &picks {
        emit(&VizijEvent::Pick {
            instance: &pick.instance_id,
            element: pick.element_id.as_deref(),
        });
    }
}

/// Send a `safeArea` event for each Vizij whose safe area moved, appeared or
/// went since the last one sent, and, for a `snapshot`, for every Vizij that
/// has one.
fn report_safe_areas(areas: &SafeAreas, snapshot: bool) {
    let now: HashMap<&str, [f32; 4]> = areas
        .0
        .iter()
        .map(|(id, area)| {
            (
                id.as_str(),
                [area.min.x, area.min.y, area.width(), area.height()],
            )
        })
        .collect();
    let changes: Vec<(String, Option<[f32; 4]>)> = AREAS.with(|sent| {
        let mut sent = sent.borrow_mut();
        let mut changes: Vec<(String, Option<[f32; 4]>)> = now
            .iter()
            .filter(|(id, area)| snapshot || sent.get(**id) != Some(*area))
            .map(|(id, area)| (id.to_string(), Some(*area)))
            .collect();
        changes.extend(
            sent.keys()
                .filter(|id| !now.contains_key(id.as_str()))
                .map(|id| (id.clone(), None)),
        );
        for (id, area) in &changes {
            match area {
                Some(area) => sent.insert(id.clone(), *area),
                None => sent.remove(id),
            };
        }
        changes
    });
    for (instance, area) in &changes {
        emit(&VizijEvent::SafeArea {
            instance,
            area: area.map(|[x, y, width, height]| Area {
                x,
                y,
                width,
                height,
            }),
        });
    }
}

/// Create the page's one App over `canvas` (a CSS selector): the view, its
/// events, no Vizij yet. `options_json`, every field optional:
/// - `background`: `RRGGBB`; absent, the canvas stays transparent wherever
///   nothing is drawn, and each Vizij's rectangle too;
/// - `fit`: `contain` (default), `cover` or `stretch`;
/// - `zoom`: one factor, or `[x, y]`;
/// - `ambient`: the three.js-style ambient intensity (default π/2);
/// - `unlit`: render pure albedo.
///
/// `fit` and `zoom` are every Vizij's defaults; [`set_view`] overrides them
/// for one. Mounting twice is an error; a page has one App.
#[wasm_bindgen]
pub fn mount(canvas: String, options_json: Option<String>) -> Result<(), JsValue> {
    if PAGE.with(|page| page.borrow().is_some()) {
        return Err(JsValue::from_str("already mounted: a page has one App"));
    }
    let _ = console_log::init_with_level(log::Level::Info);
    let options = parse_view_options(options_json.as_deref())?;
    let (events_tx, events_rx) = std::sync::mpsc::channel();
    let modifiers = HeldModifiers::default();

    let mut app = App::new();
    FaceAssets::register(&mut app);
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Vizij".into(),
                    canvas: Some(canvas),
                    fit_canvas_to_parent: true,
                    prevent_default_event_handling: false,
                    transparent: true,
                    ..default()
                }),
                ..default()
            })
            // The faces are served from memory ([`FaceAssets`]); no `.meta`
            // file exists to probe for, and a probe would be a fetch.
            .set(bevy::asset::AssetPlugin {
                meta_check: bevy::asset::AssetMetaCheck::Never,
                ..default()
            }),
    )
    // Wherever no Vizij's rectangle draws, the canvas shows the page.
    .insert_resource(ClearColor(Color::NONE))
    .insert_resource(options)
    .insert_resource(ViewEvents(Mutex::new(events_rx)))
    .insert_resource(modifiers.clone())
    .add_plugins(view::ViewPlugin)
    .add_systems(Last, report);
    PAGE.with(|page| {
        *page.borrow_mut() = Some(Page {
            events: events_tx,
            modifiers,
        })
    });
    // On the web the winit runner spawns the loop and returns at once.
    app.run();
    Ok(())
}

/// Set the function the App's events go to, replacing any earlier one. Each
/// call gets one event object; its `type` says which ([`VizijEvent`]; the
/// package's `VizijEvent` type). Events from before a handler is set are
/// not kept, but a new handler starts with the state it would otherwise
/// hear of only once it changes: the next frame sends the overlay and every
/// Vizij's safe area as they stand.
#[wasm_bindgen(js_name = setEventHandler)]
pub fn set_event_handler(handler: js_sys::Function) {
    HANDLER.with(|h| *h.borrow_mut() = Some(handler));
    SNAPSHOT.with(|snapshot| snapshot.set(true));
}

/// Send a request to the mounted App.
fn send(event: ViewEvent) -> Result<(), JsValue> {
    PAGE.with(|page| match page.borrow().as_ref() {
        Some(page) => page
            .events
            .send(event)
            .map_err(|_| JsValue::from_str("the App is gone")),
        None => Err(JsValue::from_str("not mounted: call mount(canvas) first")),
    })
}

/// Load a Vizij into the instance `instance`, the page's own name for it,
/// and start its device: the GLB's bindings and bundle are read, its graphs
/// composed (`options_json` as [`compose_vizij`]'s: `graphs`, `ros4hri`,
/// default `false`, plus `stageNeutral`, default `true`, `animations`,
/// default `true`, `speechApiUrl`, the TTS deployment, and `key`, the
/// page's name for the content, handed back in the load's answer), the
/// device built over `RigHal` + `BlackboardStore` with the animation module,
/// the rest module behind [`VizijRuntime::reset`] and the skills, its keys
/// declared with where they rest, the bundle's animations loaded into it
/// unless `animations` is `false` ([`face::load_animations`]), the program
/// `program` names (`auto`, `none` or an id, as [`compose_vizij`]'s) running
/// beside its graph as a task run ([`face::spawn_program`]) rather than
/// composed into it, and — given `play`, the page's playback hook
/// ([`vizij_arora_tts::Config::play`]) — the speech provider, and the scene
/// queued for the App. `modules` optionally loads Arora wasm modules into
/// the device's engine as guests: a JS array of `{ headerJson, wasmBytes }`
/// (the module's header as JSON, its `.wasm` bytes as a `Uint8Array`); their
/// functions are then reachable by id from `call` and from the graph's
/// `ExternalFunction` nodes. The module set is fixed at build.
///
/// The device comes back at once, JS-owned: step it, or `run` it, and `free`
/// it once its face is unloaded or replaced. The face is answered on the
/// page's handler: `loaded` once its scene is indexed, `loadFailed` if its
/// scene fails to load, a later load into the instance replaces it first,
/// or the instance is unloaded; the device of a load that failed is the
/// page's to free. Refused at once, with nothing queued, if the GLB does not
/// read or its graphs do not build.
///
/// Under an instance already showing a Vizij this replaces it — how an
/// authoring page reloads a structurally edited Vizij from its exported
/// bytes: the previous scene keeps drawing until the new one is ready, its
/// placement, selection and view holds carry over, and the new device holds
/// no keys ([`VizijRuntime::hold_keys`]).
#[wasm_bindgen]
pub fn load(
    instance: String,
    glb: Vec<u8>,
    options_json: Option<String>,
    play: Option<js_sys::Function>,
    modules: Option<js_sys::Array>,
) -> Result<VizijRuntime, JsValue> {
    let (mut config, stage_neutral) = parse_face_config(options_json.as_deref())?;
    let playback = play
        .as_ref()
        .map(|_| vizij_arora_behavior::speech::PlaybackScope::default());
    config.speech = play.zip(playback.clone()).map(|(play, scope)| {
        let api_base = speech_api_url(options_json.as_deref());
        let provider: face::SpeechProvider = std::rc::Rc::new(move || {
            vizij_arora_tts::host_module_with_scope(
                vizij_arora_tts::Config {
                    api_base: api_base.clone(),
                    play: play.clone(),
                },
                scope.clone(),
            )
        });
        provider
    });
    let LoadedFace { meta, spec, .. } =
        face::load_face(&glb, &config).map_err(|e| JsValue::from_str(&format!("{e:#}")))?;
    let rig = RigHal::with_description(face::description(&meta.bundle));
    let store = BlackboardStore::new();
    if stage_neutral {
        face::stage_neutral_pose(&store, &meta);
    }
    face::declare_keys(
        &store,
        &spec,
        &meta.bundle.programs,
        &meta.bundle.neutral_stage_writes(),
        &face::rig_ranges(&meta.bundle),
    );
    let speech = config.speech.as_ref().map(|build| build());
    let guests = parse_modules(modules)?;
    let (builder, holds) = face::builder_with_playback(
        &spec,
        rig.clone(),
        store.clone(),
        &meta.bundle.skills,
        speech,
        guests,
        playback,
    )
    .ok_or_else(|| JsValue::from_str("the composed graph does not encode (see the console)"))?;
    let mut arora = builder
        .build()
        .map_err(|e| JsValue::from_str(&format!("arora build failed: {e:?}")))?;
    if loads_animations(options_json.as_deref()) {
        face::load_animations(&mut arora, &meta.bundle)
            .map_err(|e| JsValue::from_str(&format!("loading the Vizij's animations: {e:#}")))?;
    }
    face::spawn_program(&mut arora, &meta.bundle, &config.program)
        .map_err(|e| JsValue::from_str(&format!("{e:#}")))?;
    let rig_prefix = meta.bundle.rig_prefix();
    let channel_keys = meta.bundle.channel_keys();
    // The bytes move into the App's asset source; the copy wasm-bindgen made
    // from the page's buffer is the only one.
    send(ViewEvent::LoadFace {
        face_id: instance.clone(),
        meta: Box::new(meta),
        glb,
        rig,
    })?;
    let key = load_key(options_json.as_deref());
    KEYS.with(|keys| {
        keys.borrow_mut()
            .entry(instance.clone())
            .or_default()
            .push_back(key)
    });
    not_ready(&instance);
    Ok(VizijRuntime {
        instance,
        rig_prefix,
        inner: Rc::new(AroraWeb::from(arora)),
        started: Rc::new(Cell::new(false)),
        waiting: RefCell::new(None),
        holds,
        channel_keys,
    })
}

/// Take the Vizij in `instance` down: its scene, its camera, its GLB, its
/// selection and view holds, and anything still loading into it, which is
/// answered with `loadFailed`. The device the page holds keeps stepping,
/// its key holds with it, until the page frees it.
#[wasm_bindgen]
pub fn unload(instance: String) -> Result<(), JsValue> {
    send(ViewEvent::UnloadFace {
        face_id: instance.clone(),
    })?;
    not_ready(&instance);
    Ok(())
}

/// The error a load into an instance is answered with (`loadFailed`) when
/// the instance is unloaded first: what a page that settles such a load at
/// the unload, before the answer arrives, rejects it with, so the two never
/// disagree.
#[wasm_bindgen(js_name = unloadedError)]
pub fn unloaded_error() -> String {
    view::UNLOADED.into()
}

/// Read the Vizij as not ready from now on, rather than from the App's next
/// report: a device's time would otherwise start from the face the request
/// replaces or takes down.
fn not_ready(instance: &str) {
    if let Ok(mut ready) = READY.lock() {
        ready.retain(|(id, _)| id != instance);
    }
}

/// When the Vizij was first drawn, as the App last reported; `None` while it
/// is not ready.
fn drawn_since(instance: &str) -> Option<Instant> {
    READY.lock().ok().and_then(|ready| {
        ready
            .iter()
            .find(|(id, _)| id == instance)
            .map(|(_, since)| *since)
    })
}

/// Resolves at the App's report of the frame that draws the Vizij first.
fn when_drawn(instance: &str) -> oneshot::Receiver<()> {
    let (drawn, wait) = oneshot::channel();
    DRAWN.with(|waiting| waiting.borrow_mut().push((instance.to_string(), drawn)));
    wait
}

/// Where the Vizij in `instance` draws on the canvas: `rect`, as `[x, y,
/// width, height]` in CSS pixels from the canvas's top-left corner — how
/// several Vizijs share one canvas — or, empty, the whole canvas. Any
/// rectangle: the Vizij is framed on all of it and the part on the canvas
/// draws, so a rectangle scrolled past an edge shows its Vizij cut off
/// there; an empty one (a width or height of 0 or less) or one wholly off
/// the canvas draws nothing. Kept across the Vizij's reloads, and may be
/// set before it loads.
#[wasm_bindgen]
pub fn place(instance: String, rect: Vec<f64>) -> Result<(), JsValue> {
    let rect = match rect.as_slice() {
        [] => None,
        &[x, y, width, height] => {
            let scale = device_pixel_ratio();
            // Edges, not sizes, are rounded, so rectangles that tile in CSS
            // pixels tile in physical ones.
            let px = |v: f64| (v * scale).round() as i32;
            let min = IVec2::new(px(x), px(y));
            let max = IVec2::new(px(x + width.max(0.0)), px(y + height.max(0.0)));
            Some(IRect { min, max })
        }
        _ => {
            return Err(JsValue::from_str(
                "a placement is [x, y, width, height], or empty for the whole canvas",
            ))
        }
    };
    send(ViewEvent::PlaceFace {
        face_id: instance,
        rect,
    })
}

/// Frame and tone-map the Vizij in `instance`, over the page's [`mount`]
/// options. `view_json`, every field optional:
/// - `bounds`: `{ center: { x, y }, size: { x, y } }`, the world rectangle
///   the camera frames in place of the GLB's authored rootBounds (the shape
///   [`describe`] reports them in);
/// - `fit`: `contain`, `cover` or `stretch`;
/// - `zoom`: one factor, or `[x, y]`;
/// - `toneMapping`: `none` (default), `agx`, `aces` or `neutral` — the
///   authoring app's curves, as three.js computes them.
///
/// Each call replaces the Vizij's previous view: a framing field left out
/// takes the page's, and `{}` hands the Vizij back to the page. The view is
/// kept across the Vizij's reloads, and can be set before it loads.
#[wasm_bindgen(js_name = setView)]
pub fn set_view(instance: String, view_json: Option<String>) -> Result<(), JsValue> {
    let view = parse_face_view(view_json.as_deref())?;
    send(ViewEvent::SetFaceView {
        face_id: instance,
        view,
    })
}

/// Outline the elements `elements` of the Vizij in `instance` (the ids its
/// RobotData declares, as [`describe`] lists them) in the selection red,
/// replacing the previous selection; an empty list clears it. One line runs
/// around the whole of what is selected, over whatever stands in front of
/// it; a selected group outlines every element mesh under it. Kept across
/// the Vizij's reloads; an id the Vizij does not declare outlines nothing.
#[wasm_bindgen(js_name = setSelection)]
pub fn set_selection(instance: String, elements: Vec<String>) -> Result<(), JsValue> {
    send(ViewEvent::SetSelection {
        face_id: instance,
        elements,
    })
}

/// Add, remove, show, move or change a control, by a command as JSON in the
/// shape `@semio/scene` takes (`{ op: "add", key, control }`, …). A control on
/// a Vizij names it by its instance; a goal names the Vizij it is used through
/// as its `view`. Takes effect in the next frame, or, for a control or a goal
/// on a Vizij with a load under way, once that load is answered, on the Vizij
/// showing after it. A joint control, and a goal naming no `view`, are
/// refused with an error ([`view::refuse_controls`]).
#[wasm_bindgen]
pub fn control(command: String) -> Result<(), JsValue> {
    let command = serde_json::from_str(&command)
        .map_err(|e| JsValue::from_str(&format!("not a control command: {e}")))?;
    crate::view::refuse_controls(&command).map_err(|e| JsValue::from_str(&e))?;
    send(ViewEvent::Control(command))
}

/// Abandon the drag in hand on a control, if there is one: it closes with a
/// `cancel` event, and nothing more is sent for it, the button coming up
/// included. For what the App cannot see itself — Escape, the window losing
/// focus, a `pointercancel`, the page hidden. Takes effect in the next
/// frame, before the controls handle the pointer in it.
#[wasm_bindgen(js_name = cancelDrag)]
pub fn cancel_drag() -> Result<(), JsValue> {
    send(ViewEvent::CancelDrag)
}

/// Say which modifier keys are held, for the App to stamp on each `control`
/// event from the next frame on. The page reads them from its own pointer
/// and key events, since the canvas sees no keys while it lacks focus. Only
/// the last state set before a frame reaches it: a set replaces one still
/// waiting rather than queueing behind it ([`HeldModifiers`]).
#[wasm_bindgen(js_name = setModifiers)]
pub fn set_modifiers(alt: bool, shift: bool, meta: bool, ctrl: bool) -> Result<(), JsValue> {
    PAGE.with(|page| match page.borrow().as_ref() {
        Some(page) => {
            page.modifiers.set(arora_visuals::control::Modifiers {
                alt,
                shift,
                meta,
                ctrl,
            });
            Ok(())
        }
        None => Err(JsValue::from_str("not mounted: call mount(canvas) first")),
    })
}

/// Write one value, one number or three, to `feature` of the element
/// `target` of the Vizij in `instance`, in place, with no reload: a static
/// feature, which no device output drives, edited while the page scrubs
/// it. `feature` is its RobotData name — `translation`, `rotation` (an
/// euler, radians), `scale` (three, or one scaling evenly), `color`,
/// `emissive` (linear RGB), `opacity`, `metalness`, `emissiveIntensity`
/// (one), one component of a triple by Studio's per-axis name
/// (`translation.x`, `rotation.r`, `color.g`: one), or one of the element's
/// morph target names (a weight). Applied once the Vizij is indexed; a
/// reload shows what its GLB carries.
///
/// `feature` is required: a Vizij's animatables are its device's outputs,
/// which the device writes every step, so the page writes them through the
/// device's store ([`VizijRuntime::set_value`]) or holds them
/// ([`VizijRuntime::hold`]).
#[wasm_bindgen(js_name = setValue)]
pub fn set_value(
    instance: String,
    target: String,
    feature: String,
    values: Vec<f32>,
) -> Result<(), JsValue> {
    if feature.is_empty() {
        return Err(JsValue::from_str(
            "a Vizij's animatables are its device's outputs: name the element's feature, \
             or write the device's keys through its runtime",
        ));
    }
    let value = match values.as_slice() {
        [s] => Value::F32(*s),
        [x, y, z] => Value::ArrayF32(vec![*x, *y, *z]),
        _ => return Err(JsValue::from_str("a value is one number or three")),
    };
    send(ViewEvent::SetStaticFeature {
        face_id: instance,
        element_id: target,
        feature,
        value,
    })
}

/// Parse hold targets (`<animatable id>` or `<animatable id>:<component>`).
fn parse_hold_targets(paths: &[String]) -> Result<Vec<HoldTarget>, JsValue> {
    paths
        .iter()
        .map(|path| path.parse().map_err(|e: String| JsValue::from_str(&e)))
        .collect()
}

/// The module's linear memory, in bytes — what a page watches across Vizij
/// loads and unloads. Linear memory never shrinks; a flat reading over many
/// cycles is what "nothing leaks" looks like.
#[wasm_bindgen(js_name = memoryBytes)]
pub fn memory_bytes() -> f64 {
    (core::arch::wasm32::memory_size(0) * 65536) as f64
}

/// What a GLB declares, without loading it: `{ faceId, hardwareVersion,
/// softwareVersion, rigPrefix, rootBounds,
/// elements: [{ id, name, kind, material, morphTargets }], animatables:
/// { <id>: { node, nodes, feature } }, graphs: [{ id, kind }], programs: [{ id,
/// label, graph }], activeProgramId, neutralInputs, poses,
/// poseGroups, rigInputs, animations, metadata }` — what a page needs to build
/// its controls and name the face's paths. `poses`, `poseGroups`, `rigInputs`
/// and `animations` are [`vizij_arora_host::contents`]'s types; `metadata` is
/// the bundle's own, as authored.
#[wasm_bindgen]
pub fn describe(glb: &[u8]) -> Result<JsValue, JsValue> {
    let meta = FaceMeta::from_glb_bytes(glb).map_err(|e| JsValue::from_str(&format!("{e:#}")))?;
    js_sys::JSON::parse(&describe_json(&meta).to_string())
}

/// [`describe`]'s document.
fn describe_json(meta: &FaceMeta) -> serde_json::Value {
    let mut animatables: Vec<(String, serde_json::Value)> = meta
        .animatables
        .iter()
        .map(|(id, binding)| {
            (
                id.clone(),
                serde_json::json!({
                    "node": binding.node_names[0],
                    "nodes": binding.node_names,
                    "feature": binding.feature_name(),
                }),
            )
        })
        .collect();
    animatables.sort_by(|a, b| a.0.cmp(&b.0));
    let mut neutral: Vec<(String, serde_json::Value)> = meta
        .bundle
        .neutral_inputs
        .iter()
        .map(|(name, value)| (name.clone(), serde_json::json!(value)))
        .collect();
    neutral.sort_by(|a, b| a.0.cmp(&b.0));
    serde_json::json!({
        "faceId": meta.bundle.face_id,
        "hardwareVersion": meta.bundle.hardware_version,
        "softwareVersion": meta.bundle.software_version,
        "rigPrefix": meta.bundle.rig_prefix(),
        "rootBounds": meta.root_bounds.map(|(cx, cy, w, h)| serde_json::json!({
            "center": { "x": cx, "y": cy }, "size": { "x": w, "y": h }
        })),
        "elements": meta.elements.iter().map(|e| serde_json::json!({
            "id": e.id,
            "name": e.node_name,
            "kind": e.kind,
            "material": e.material,
            "morphTargets": e.morph_targets,
        })).collect::<Vec<_>>(),
        "animatables": animatables.into_iter().collect::<serde_json::Map<String, serde_json::Value>>(),
        "graphs": meta.bundle.graphs.iter().zip(&meta.bundle.graph_ids).map(|((kind, _), id)| serde_json::json!({
            "id": id,
            "kind": kind,
        })).collect::<Vec<_>>(),
        "programs": meta.bundle.programs.iter().map(|(id, graph)| serde_json::json!({
            "id": id,
            "label": meta.bundle.program_labels.get(id),
            "graph": graph,
        })).collect::<Vec<_>>(),
        "activeProgramId": meta.bundle.active_program_id,
        "neutralInputs": neutral.into_iter().collect::<serde_json::Map<String, serde_json::Value>>(),
        "poses": meta.bundle.poses,
        "poseGroups": meta.bundle.pose_groups,
        "rigInputs": meta.bundle.rig_inputs,
        "animations": meta.bundle.animations,
        "metadata": meta.bundle.metadata,
    })
}

/// `graph_json` (any form the spec normalizer accepts) as `run_behavior`'s
/// `behavior` argument: the graph as the interpreter module's LOAD carries
/// one, as an Arora `Value`. `invoke("run_behavior", { name, behavior })`
/// runs it beside the device's graph.
#[wasm_bindgen(js_name = behaviorValue)]
pub fn behavior_value(graph_json: &str) -> Result<JsValue, JsValue> {
    let value = parse_spec(graph_json)
        .and_then(|spec| vizij_arora_behavior::run::behavior(&spec))
        .map_err(|e| JsValue::from_str(&e))?;
    to_js(&value)
}

/// The store keys a run of `graph_json` (any form the spec normalizer
/// accepts) writes and leaves holding when halted: its output nodes' paths,
/// sorted, without the `task/…` outputs that land on the run's own keys —
/// what `invoke("reset_keys", { keys: { strs } })` takes to return a halted
/// program's outputs to rest.
#[wasm_bindgen(js_name = outputKeys)]
pub fn output_keys(graph_json: &str) -> Result<Vec<String>, JsValue> {
    let spec = parse_spec(graph_json).map_err(|e| JsValue::from_str(&e))?;
    Ok(vizij_arora_behavior::run::outputs(&spec)
        .into_iter()
        .map(|key| key.path)
        .collect())
}

/// The graph edits that change run `run`'s behavior in place from
/// `from_json`, the graph it runs (what it was spawned with, or the `to` of
/// the edit before), to `to_json`: what `applyGraphEdits` takes. A run's
/// nodes live in the device's graph under ids the interpreter derives from
/// the run; these edits name them, so the nodes `to` keeps keep their
/// runtime state.
#[wasm_bindgen(js_name = runEdits)]
pub fn run_edits(run: &str, from_json: &str, to_json: &str) -> Result<JsValue, JsValue> {
    let run = Uuid::parse_str(run).map_err(|e| JsValue::from_str(&format!("run id: {e}")))?;
    let from = parse_spec(from_json).map_err(|e| JsValue::from_str(&e))?;
    let to = parse_spec(to_json).map_err(|e| JsValue::from_str(&e))?;
    let edits = vizij_arora_behavior::run::edit(arora_behavior::TaskId(run), &from, &to)
        .map_err(|e| JsValue::from_str(&e))?;
    to_js(&edits)
}

/// A Vizij's device, JS-owned: the composed [`Arora`] behind
/// [`arora_web::AroraWeb`]'s surface — `step`, `run`, `stop`, the store
/// accessors, and the calls any client of the device makes (`call`,
/// `invoke`, `spawn`, `halt`, `listKeys`, `describeMethods`) — plus the
/// interpreter module's LOAD and EDIT of a Vizij graph (`loadGraph`,
/// `applyGraphEdits`), and the page's holds on store keys against the
/// Vizij's behavior (`holdKeys`, `releaseKeys`).
///
/// An operation that changes the device settles as `AroraWeb`'s do: while no
/// `run` is ongoing, a step at a zero dt applies it, shared by the operations
/// and store writes of one turn, in the order they were issued, unless the
/// page steps in the same turn; while `run` owns the device, the run's next
/// step does. `releaseKeys` takes the same step. `listKeys` and
/// `describeMethods` answer at once, with no step.
///
/// The device's time starts at its Vizij's first drawn frame (its `ready` event):
/// until then a step advances no time, and a `run` waits for that frame.
#[wasm_bindgen]
pub struct VizijRuntime {
    instance: String,
    rig_prefix: String,
    inner: Rc<AroraWeb>,
    /// Whether the device's time has started: its Vizij has been drawn, or
    /// it has none.
    started: Rc<Cell<bool>>,
    /// A `run` waiting for the Vizij to be drawn: dropping it gives the run
    /// up.
    waiting: RefCell<Option<oneshot::Sender<()>>>,
    /// The store keys the device's interpreter leaves to the page
    /// ([`hold_keys`](Self::hold_keys)).
    holds: KeyHolds,
    /// How the Vizij's animation channels name store keys, through its rig.
    channel_keys: ChannelKeys,
}

#[wasm_bindgen]
impl VizijRuntime {
    /// A device with no Vizij: `graph_json` (any form the spec normalizer
    /// accepts) as its behavior over a fresh store and rig, its free inputs
    /// declared resting at their authored defaults, the animation and rest
    /// modules host-linked and `modules` loaded as guests (as
    /// [`load`]'s). Nothing to draw; a test bench, a graph run in
    /// Node. Omit the graph for the passthrough proof graph
    /// (`sensor/x` → `actuator/y`).
    #[wasm_bindgen(js_name = fromGraph)]
    pub fn from_graph(
        graph_json: Option<String>,
        modules: Option<js_sys::Array>,
    ) -> Result<VizijRuntime, JsValue> {
        let spec = match graph_json {
            Some(json) => json,
            None => passthrough_json("sensor/x", "actuator/y"),
        };
        parse_spec(&spec).map_err(|e| JsValue::from_str(&e))?;
        let store = BlackboardStore::new();
        face::declare_keys(&store, &spec, &[], &[], &face::InputRanges::default());
        let guests = parse_modules(modules)?;
        let (builder, holds) =
            face::builder_with_guests(&spec, RigHal::new(), store.clone(), &[], None, guests)
                .ok_or_else(|| JsValue::from_str("the graph does not encode (see the console)"))?;
        let arora = builder
            .build()
            .map_err(|e| JsValue::from_str(&format!("arora build failed: {e:?}")))?;
        Ok(VizijRuntime {
            instance: String::new(),
            rig_prefix: String::new(),
            inner: Rc::new(AroraWeb::from(arora)),
            // Nothing to draw: its time starts with it.
            started: Rc::new(Cell::new(true)),
            waiting: RefCell::new(None),
            holds,
            channel_keys: ChannelKeys::default(),
        })
    }

    /// The instance the Vizij was loaded into (empty for a device with no
    /// Vizij).
    #[wasm_bindgen(getter)]
    pub fn instance(&self) -> String {
        self.instance.clone()
    }

    /// The prefix the Vizij's own paths live under (`rig/<faceId>/`), empty
    /// when the GLB's bundle names no `faceId`.
    #[wasm_bindgen(getter, js_name = rigPrefix)]
    pub fn rig_prefix(&self) -> String {
        self.rig_prefix.clone()
    }

    /// Hold rig outputs of the Vizij against this device: each path is an
    /// animatable id (bare, or as its rig path `rig/<faceId>/<id>`), held
    /// whole, or `<id>:<component>` — `x`, `y`, `z` of a vector or euler,
    /// `r`, `g`, `b` of a colour — held alone while the other components
    /// follow the device. A held output keeps the value the Vizij shows
    /// while the device writes on; the device and its store are untouched.
    /// Holds are the view's, kept per Vizij across its reloads.
    pub fn hold(&self, paths: Vec<String>) -> Result<(), JsValue> {
        let targets = parse_hold_targets(&paths)?;
        send(ViewEvent::Hold {
            face_id: self.shown_vizij()?,
            targets,
        })
    }

    /// Let held outputs follow the device again: `paths` as [`hold`](Self::hold)'s,
    /// each released as it was held (releasing an animatable leaves its held
    /// components held); omitted, every hold of the Vizij is released.
    pub fn release(&self, paths: Option<Vec<String>>) -> Result<(), JsValue> {
        let targets = paths.as_deref().map(parse_hold_targets).transpose()?;
        send(ViewEvent::Release {
            face_id: self.shown_vizij()?,
            targets,
        })
    }

    /// Hold store keys — full store paths — at the values clients write: from
    /// the next step until they are released, the Vizij's own behavior — its
    /// graphs, its program and skill runs, its animations — does not write
    /// them, while a client's write (`setValue`, `writeValues`, the rest
    /// module's reset) still does. What the graphs compute from a held key
    /// follows the client's value. A held key no client has written keeps
    /// the value it had; holding a key the behavior does not write changes
    /// nothing. The holds are the device's, one set whoever holds: a
    /// reloaded Vizij starts with none.
    #[wasm_bindgen(js_name = holdKeys)]
    pub fn hold_keys(&self, keys: Vec<String>) {
        self.holds.hold(keys.into_iter().map(Key::from));
    }

    /// Return held keys to the Vizij's behavior; omitted, every held key,
    /// whoever held it. A key the behavior writes every step — a graph's
    /// output, a run's, an animation's — takes its writer's value at the
    /// next step: while no `run` is ongoing, a step at a zero dt the release
    /// asks for, shared with the turn's operations and store writes unless
    /// the page steps in the same turn; under `run`, the run's next step.
    #[wasm_bindgen(js_name = releaseKeys)]
    pub fn release_keys(&self, keys: Option<Vec<String>>) {
        self.holds
            .release(keys.map(|keys| keys.into_iter().map(Key::from).collect()));
        self.inner.request_step();
    }

    /// The instance this device's Vizij was loaded into; an error for a
    /// device with none.
    fn shown_vizij(&self) -> Result<String, JsValue> {
        if self.instance.is_empty() {
            return Err(JsValue::from_str("this device shows no Vizij"));
        }
        Ok(self.instance.clone())
    }

    /// Advance the device one step. `dt_ms` is the wall time elapsed since
    /// the previous step, in milliseconds. A step of 0 advances no time: it
    /// carries changes through the Vizij's graphs and runs and moves nothing
    /// that time drives (clocks, oscillators, noise, springs, dampers,
    /// slews, animations), so a paused Vizij shows each edit the face
    /// computes without time; one that reaches a smoother is its new target,
    /// shown once time passes. A `say` run follows its audio, which plays in
    /// real time. Unavailable while `run` owns the device.
    ///
    /// Until its Vizij is first drawn (its `ready` event) every step is a step of 0,
    /// whatever `dt_ms` says, and the first step after advances the time
    /// since that frame, at most `dt_ms`: the device's time starts where
    /// the page first shows the face, not where the page created it.
    pub fn step(&self, dt_ms: f64) -> Result<(), JsValue> {
        self.inner.step(self.device_dt(dt_ms))
    }

    /// The time a step of `dt_ms` advances the device by.
    fn device_dt(&self, dt_ms: f64) -> f64 {
        if self.started.get() {
            return dt_ms;
        }
        match drawn_since(&self.instance) {
            None => 0.0,
            Some(since) => {
                self.started.set(true);
                dt_ms.min(since.elapsed().as_secs_f64() * 1_000.0)
            }
        }
    }

    /// Hand the device its own loop at `period_ms` (default ~100 Hz) until
    /// `stop`. The rest of the surface keeps working meanwhile. A failing
    /// behavior tick does not end the loop — it stands as `behaviorError`
    /// until a tick recovers; the promise rejects only if the runtime itself
    /// fails.
    ///
    /// Called before its Vizij is first drawn (its `ready` event), the loop starts
    /// at that frame, so its first step advances the time since: until
    /// then the device stays the page's, as before a `run`, its operations
    /// settling at a zero dt. `stop` in the meantime gives the run up, and
    /// the promise resolves.
    pub fn run(&self, period_ms: Option<f64>) -> js_sys::Promise {
        if self.started.get() || drawn_since(&self.instance).is_some() {
            self.started.set(true);
            return self.inner.run(period_ms);
        }
        if self
            .waiting
            .borrow()
            .as_ref()
            .is_some_and(|waiting| !waiting.is_canceled())
        {
            return js_sys::Promise::reject(&JsValue::from_str("the device is already running"));
        }
        let drawn = when_drawn(&self.instance);
        let (waiting, given_up) = oneshot::channel::<()>();
        *self.waiting.borrow_mut() = Some(waiting);
        let inner = self.inner.clone();
        let started = self.started.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            // `stop`, or the device's `free`, drops the waiting end first.
            let Either::Left((Ok(()), _)) = future::select(drawn, given_up).await else {
                return Ok(JsValue::UNDEFINED);
            };
            started.set(true);
            wasm_bindgen_futures::JsFuture::from(inner.run(period_ms)).await
        })
    }

    /// Reclaim the device from `run`: the loop ends at its next step
    /// boundary and `step` works again. A `run` still waiting for its Vizij
    /// to be drawn is given up.
    pub fn stop(&self) {
        self.waiting.borrow_mut().take();
        self.inner.stop()
    }

    /// Whether `run` currently owns the device.
    #[wasm_bindgen(getter)]
    pub fn running(&self) -> bool {
        self.inner.running()
    }

    /// The behavior's standing error — the message of its latest failed
    /// tick, `undefined` while it is healthy.
    #[wasm_bindgen(getter, js_name = behaviorError)]
    pub fn behavior_error(&self) -> Option<String> {
        self.inner.behavior_error()
    }

    /// Resolves on the next change of the standing error, with the new
    /// reading; one await may be pending at a time.
    #[wasm_bindgen(js_name = behaviorErrorChanged)]
    pub fn behavior_error_changed(&self) -> js_sys::Promise {
        self.inner.behavior_error_changed()
    }

    /// Call a module function through the device: `call_json` is an Arora
    /// `Call` as JSON, naming its module and its function by id. The promise
    /// resolves to the `CallResult` as JSON once the call is applied.
    pub fn call(&self, call_json: &str) -> js_sys::Promise {
        self.inner.call(call_json)
    }

    /// Call a method the device describes, by name, with `args_json` an
    /// object of parameter name to value in any accepted vizij payload form:
    /// Arora's by-name invoke, as a bridge client sends it. A method that
    /// returns a task status starts a run, and the promise resolves to its
    /// run handle (`{ run, status, … }`); any other resolves to its return
    /// value. A name two modules export needs `module_id` to choose one.
    pub fn invoke(
        &self,
        method: &str,
        args_json: &str,
        module_id: Option<String>,
    ) -> Result<js_sys::Promise, JsValue> {
        let args = normalize_values_map_str(args_json)?;
        Ok(self.inner.invoke(method, &args, module_id))
    }

    /// Start a task run of `call_json` (an Arora `Call` naming a described
    /// task method) through the interpreter module's SPAWN. Resolves to the
    /// run's handle (`{ run, status, … }`).
    pub fn spawn(&self, call_json: &str) -> js_sys::Promise {
        self.inner.spawn(call_json)
    }

    /// Halt run `run` (its handle's `run`) through the interpreter
    /// module's HALT. Resolves once the halt has been applied: the run's
    /// status key then reads terminal.
    pub fn halt(&self, run: &str) -> js_sys::Promise {
        self.inner.halt(run)
    }

    /// The keys the device holds or describes, under `prefix` when given,
    /// each with its meta: Arora's ListKeys, answered at once.
    #[wasm_bindgen(js_name = listKeys)]
    pub fn list_keys(&self, prefix: Option<String>) -> js_sys::Promise {
        self.inner.list_keys(prefix)
    }

    /// The methods the device describes, under `prefix` when given, with
    /// their signatures: Arora's DescribeMethods, answered at once.
    #[wasm_bindgen(js_name = describeMethods)]
    pub fn describe_methods(&self, prefix: Option<String>) -> js_sys::Promise {
        self.inner.describe_methods(prefix)
    }

    /// Replace the device's running graph **in place**: the store, the
    /// modules and the device survive the swap, and the runs run on. The
    /// promise resolves once the step that applies it has run the new graph.
    #[wasm_bindgen(js_name = loadGraph)]
    pub fn load_graph(&self, graph_json: &str) -> js_sys::Promise {
        let call = match parse_spec(graph_json).and_then(|spec| encode_load_call(&spec)) {
            Ok(call) => call,
            Err(e) => return js_sys::Promise::reject(&JsValue::from_str(&e)),
        };
        self.dispatch(call)
    }

    /// Edit the running graph **in place**: `edits_json` is a spec-level
    /// diff (`upsert_nodes`, `remove_nodes`, `upsert_edges`, `remove_edges`).
    /// Unchanged nodes keep their state. The promise resolves once the step
    /// that applies it has run the edited graph.
    #[wasm_bindgen(js_name = applyGraphEdits)]
    pub fn apply_graph_edits(&self, edits_json: &str) -> js_sys::Promise {
        let call = match parse_spec_diff(edits_json).and_then(|diff| encode_edit_call(&diff)) {
            Ok(call) => call,
            Err(e) => return js_sys::Promise::reject(&JsValue::from_str(&e)),
        };
        self.dispatch(call)
    }

    /// Dispatch `call` through the device's in-process caller, settled as
    /// `AroraWeb`'s own operations are; the promise resolves to the
    /// `CallResult` as JSON.
    fn dispatch(&self, call: Call) -> js_sys::Promise {
        use arora::Caller;
        let caller = self.inner.caller();
        let applied = self.inner.complete(async move { caller.call(call).await });
        wasm_bindgen_futures::future_to_promise(async move {
            let result = applied
                .await
                .map_err(|e| JsValue::from_str(&format!("call failed: {e}")))?;
            serde_json::to_string(&result)
                .map(|json| JsValue::from_str(&json))
                .map_err(|e| JsValue::from_str(&format!("serialize call result: {e}")))
        })
    }

    /// Write one key. `value_json` is any accepted vizij payload form (the
    /// canonical Arora `Value` serde or a vizij shorthand), normalized here.
    #[wasm_bindgen(js_name = setValue)]
    pub fn set_value(&self, path: &str, value_json: &str) -> Result<(), JsValue> {
        self.inner
            .set_value(path, &normalize_value_str(value_json)?)
    }

    /// Write several keys as one store change (`{ path: value }`).
    #[wasm_bindgen(js_name = writeValues)]
    pub fn write_values(&self, values_json: &str) -> Result<(), JsValue> {
        self.inner
            .write_values(&normalize_values_map_str(values_json)?)
    }

    /// Read keys (`string[]`); the result maps each path to its `Value` or
    /// `null`.
    #[wasm_bindgen(js_name = readValues)]
    pub fn read_values(&self, paths: JsValue) -> Result<JsValue, JsValue> {
        self.inner.read_values(paths)
    }

    /// Every key currently in the store, as a path → `Value` object.
    pub fn snapshot(&self) -> Result<JsValue, JsValue> {
        self.inner.snapshot()
    }

    /// The keys that changed since the last drain, each at its latest value
    /// (`null` = cleared); the first drain returns the whole current state.
    /// What the page has not drained is held as one value per changed key,
    /// however many steps it goes without draining.
    #[wasm_bindgen(js_name = drainChanges)]
    pub fn drain_changes(&self) -> Result<JsValue, JsValue> {
        self.inner.drain_changes()
    }

    /// An animation as the animation module's `load_clip` takes it:
    /// `animation_json` is an animation as [`describe`] lists them
    /// (`{ id, name, duration, tracks }`) or a bundle `animations` entry
    /// (`{ id, clip }`). Returns `{ id, name, duration, moduleAnimation }`: the
    /// animation's id, name and duration in seconds, and `moduleAnimation`,
    /// its `Clip` (format 2.0) as an Arora `Value` — each track keyed by the store key
    /// its channel names through the Vizij's rig, as the Vizij's own
    /// animations are ([`face::load_animations`]), and as [`channel_keys`]
    /// names them from the Vizij's glTF document. On a device with no Vizij
    /// a channel is its own key.
    #[wasm_bindgen(js_name = moduleAnimation)]
    pub fn module_animation(&self, animation_json: &str) -> Result<JsValue, JsValue> {
        let json: serde_json::Value = serde_json::from_str(animation_json)
            .map_err(|e| JsValue::from_str(&format!("animation is not JSON: {e}")))?;
        let animation = vizij_arora_host::contents::animation(&json)
            .ok_or_else(|| JsValue::from_str("an animation needs an id"))?;
        let module_animation: arora_types::value::Value =
            crate::modules::animation::module_animation(&animation, &self.channel_keys).into();
        // Serialized as it is, not through a `serde_json::Value` tree: a long
        // animation's tree would hold tens of times its text in the wasm heap.
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Converted<'a> {
            id: &'a str,
            name: &'a Option<String>,
            duration: f64,
            module_animation: arora_types::value::Value,
        }
        to_js(&Converted {
            id: &animation.id,
            name: &animation.name,
            duration: animation.duration,
            module_animation,
        })
    }
}

/// `value` as a JS value, through JSON.
fn to_js<T: serde::Serialize + ?Sized>(value: &T) -> Result<JsValue, JsValue> {
    let json = serde_json::to_string(value).map_err(|e| JsValue::from_str(&e.to_string()))?;
    js_sys::JSON::parse(&json)
}

/// `window.devicePixelRatio`, 1 where there is no window.
fn device_pixel_ratio() -> f64 {
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("devicePixelRatio"))
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0)
}

/// [`mount`]'s options.
fn parse_view_options(json: Option<&str>) -> Result<ViewOptions, JsValue> {
    let options: serde_json::Value = match json {
        None | Some("") => serde_json::Value::Null,
        Some(json) => serde_json::from_str(json)
            .map_err(|e| JsValue::from_str(&format!("options JSON: {e}")))?,
    };
    let background = match options
        .get("background")
        .and_then(serde_json::Value::as_str)
    {
        Some(hex) => {
            let [r, g, b] = face::parse_rgb(hex).map_err(|e| JsValue::from_str(&e.to_string()))?;
            Color::srgb_u8(r, g, b)
        }
        None => Color::NONE,
    };
    Ok(ViewOptions {
        background,
        fit: parse_fit(&options)?.unwrap_or(Fit::Contain),
        zoom: parse_zoom(&options)?.unwrap_or(Vec2::ONE),
        ambient: options
            .get("ambient")
            .and_then(serde_json::Value::as_f64)
            .map(|a| a as f32)
            .unwrap_or(std::f32::consts::FRAC_PI_2),
        unlit: options
            .get("unlit")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

/// [`set_view`]'s view.
fn parse_face_view(json: Option<&str>) -> Result<FaceView, JsValue> {
    let view: serde_json::Value = match json {
        None | Some("") => serde_json::Value::Null,
        Some(json) => {
            serde_json::from_str(json).map_err(|e| JsValue::from_str(&format!("view JSON: {e}")))?
        }
    };
    let bounds = match view.get("bounds") {
        None | Some(serde_json::Value::Null) => None,
        Some(bounds) => {
            let number = |field: &str, axis: &str| {
                bounds
                    .get(field)
                    .and_then(|v| v.get(axis))
                    .and_then(serde_json::Value::as_f64)
                    .filter(|v| v.is_finite())
                    .map(|v| v as f32)
            };
            let (Some(cx), Some(cy), Some(width), Some(height)) = (
                number("center", "x"),
                number("center", "y"),
                number("size", "x"),
                number("size", "y"),
            ) else {
                return Err(JsValue::from_str(
                    "bounds must be { center: { x, y }, size: { x, y } }",
                ));
            };
            if !(width > 0.0 && height > 0.0) {
                return Err(JsValue::from_str("bounds sizes must be positive"));
            }
            Some((cx, cy, width, height))
        }
    };
    let tone_mapping = match view.get("toneMapping") {
        None | Some(serde_json::Value::Null) => ToneMapping::None,
        Some(name) => name
            .as_str()
            .and_then(ToneMapping::from_name)
            .ok_or_else(|| {
                JsValue::from_str(&format!(
                    "toneMapping must be none, agx, aces or neutral, got {name}"
                ))
            })?,
    };
    Ok(FaceView {
        bounds,
        fit: parse_fit(&view)?,
        zoom: parse_zoom(&view)?,
        tone_mapping,
    })
}

/// An options object's `fit`, if it sets one.
fn parse_fit(options: &serde_json::Value) -> Result<Option<Fit>, JsValue> {
    match options.get("fit") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(fit) => match fit.as_str() {
            Some("contain") => Ok(Some(Fit::Contain)),
            Some("cover") => Ok(Some(Fit::Cover)),
            Some("stretch") => Ok(Some(Fit::Stretch)),
            _ => Err(JsValue::from_str(&format!(
                "fit must be contain, cover or stretch, got {fit}"
            ))),
        },
    }
}

/// An options object's `zoom` — one factor or `[x, y]`, positive — if it
/// sets one.
fn parse_zoom(options: &serde_json::Value) -> Result<Option<Vec2>, JsValue> {
    let zoom = match options.get("zoom") {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(serde_json::Value::Number(n)) => Vec2::splat(n.as_f64().unwrap_or(1.0) as f32),
        Some(serde_json::Value::Array(xy)) if xy.len() == 2 => Vec2::new(
            xy[0].as_f64().unwrap_or(1.0) as f32,
            xy[1].as_f64().unwrap_or(1.0) as f32,
        ),
        Some(other) => {
            return Err(JsValue::from_str(&format!(
                "zoom must be a number or [x, y], got {other}"
            )))
        }
    };
    if !(zoom.x > 0.0 && zoom.y > 0.0) {
        return Err(JsValue::from_str("zoom factors must be positive"));
    }
    Ok(Some(zoom))
}

/// [`load`]'s `speechApiUrl`, else the cloud provider's default.
fn speech_api_url(json: Option<&str>) -> String {
    json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|options| {
            options
                .get("speechApiUrl")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| vizij_arora_tts::DEFAULT_API_BASE.to_string())
}

/// [`load`]'s `key`: the page's name for the content, handed back in the
/// load's answer.
fn load_key(json: Option<&str>) -> Option<String> {
    json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|options| {
            options
                .get("key")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
}

/// [`load`]'s `animations` option: whether the face's own animations
/// load into its device (default `true`).
fn loads_animations(json: Option<&str>) -> bool {
    json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|options| {
            options
                .get("animations")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(true)
}

/// [`load`]'s options: the composition ([`compose_vizij`]'s fields) and
/// whether the neutral pose is staged.
fn parse_face_config(json: Option<&str>) -> Result<(FaceConfig, bool), JsValue> {
    let options: serde_json::Value = match json {
        None | Some("") => serde_json::Value::Null,
        Some(json) => serde_json::from_str(json)
            .map_err(|e| JsValue::from_str(&format!("options JSON: {e}")))?,
    };
    let wanted = match options.get("graphs").and_then(serde_json::Value::as_array) {
        Some(kinds) => kinds
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect(),
        None => ["rig", "pose-driver", "pose", "standard-adaptation"]
            .map(str::to_string)
            .to_vec(),
    };
    let program = match options.get("program").and_then(serde_json::Value::as_str) {
        None | Some("auto") => ProgramSelect::Auto,
        Some("none") => ProgramSelect::None,
        Some(id) => ProgramSelect::Id(id.to_string()),
    };
    let flag = |name: &str, default: bool| {
        options
            .get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(default)
    };
    Ok((
        FaceConfig {
            wanted,
            program,
            stage_neutral: flag("stageNeutral", true),
            ros4hri: flag("ros4hri", false),
            speech: None,
            frame_rate: None,
        },
        flag("stageNeutral", true),
    ))
}

/// One value's JSON, normalized: the canonical Arora `Value` it reads as, or the
/// text as given when the normalizer does not recognize it, for Arora to
/// report.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Normalized<'a> {
    Canonical(arora_types::value::Value),
    AsGiven(&'a serde_json::value::RawValue),
}

/// `value_json` in any accepted vizij payload form (canonical Arora `Value`
/// serde, or a vizij shorthand like `{"float": 0.5}` / `{"vec3": [1, 2, 3]}`),
/// read from its text: a large canonical value is read with a working set close
/// to its own size, where a `serde_json::Value` tree would hold tens of times
/// its text in the wasm heap.
fn normalize(value_json: &serde_json::value::RawValue) -> Result<Normalized<'_>, JsValue> {
    use serde_json::error::Category;
    match vizij_api_core::json::parse_value_str(value_json.get()) {
        Ok(value) => Ok(Normalized::Canonical(value)),
        Err(e) if e.classify() == Category::Data => Ok(Normalized::AsGiven(value_json)),
        Err(e) => Err(JsValue::from_str(&format!("value is not JSON: {e}"))),
    }
}

/// Normalize one value's JSON to the canonical form the store deserializes
/// (see [`normalize`]).
fn normalize_value_str(value_json: &str) -> Result<String, JsValue> {
    let raw: &serde_json::value::RawValue = serde_json::from_str(value_json)
        .map_err(|e| JsValue::from_str(&format!("value is not JSON: {e}")))?;
    serde_json::to_string(&normalize(raw)?)
        .map_err(|e| JsValue::from_str(&format!("serialize value: {e}")))
}

/// Normalize every value in a `{name: value}` object — a write batch's paths,
/// a by-name call's arguments — to the canonical Arora `Value` serde (see
/// [`normalize`]). Keys are left untouched.
fn normalize_values_map_str(values_json: &str) -> Result<String, JsValue> {
    let map: BTreeMap<String, &serde_json::value::RawValue> = serde_json::from_str(values_json)
        .map_err(|e| JsValue::from_str(&format!("values are not a JSON object: {e}")))?;
    let normalized = map
        .into_iter()
        .map(|(name, value)| Ok((name, normalize(value)?)))
        .collect::<Result<BTreeMap<_, _>, JsValue>>()?;
    serde_json::to_string(&normalized)
        .map_err(|e| JsValue::from_str(&format!("serialize values: {e}")))
}

/// The standard mappings Vizij ships (ROS4HRI, …) as a JS array of
/// `{ id, title, description }` — the introspectable list an authoring app
/// offers for opt-in. A *mapping* is a graph that implements one profile in
/// terms of another; the profiles themselves are listed by [`profiles`].
#[wasm_bindgen(js_name = mappings)]
pub fn mappings() -> Result<JsValue, JsValue> {
    let list = vizij_arora_host::mappings::standard_mappings_json();
    let json =
        serde_json::to_string(&list).map_err(|e| JsValue::from_str(&format!("mappings: {e}")))?;
    js_sys::JSON::parse(&json)
}

/// A standard mapping's graph as a JS object, ready to compose or embed —
/// the face-standard paths it reads and writes (`standard/vizij/*`)
/// prefixed with `rig_prefix` (e.g. `rig/quori_latest/`; empty for the
/// unprefixed graph). `null` for an unknown id (see [`mappings`]).
#[wasm_bindgen(js_name = mapping)]
pub fn mapping(id: &str, rig_prefix: &str) -> Result<JsValue, JsValue> {
    match vizij_arora_host::mappings::standard_mapping_source(id, rig_prefix) {
        Some((_, spec)) => {
            let json = serde_json::to_string(&spec)
                .map_err(|e| JsValue::from_str(&format!("mapping {id}: {e}")))?;
            js_sys::JSON::parse(&json)
        }
        None => Ok(JsValue::NULL),
    }
}

/// The profiles Vizij ships as a JS array of `{ id, version, title,
/// description, scope, keys }` — where a *profile* is an interface: the set
/// of store paths and their types one party exposes to another. The
/// introspectable list an authoring app's import picker offers.
#[wasm_bindgen(js_name = profiles)]
pub fn profiles() -> Result<JsValue, JsValue> {
    let list = vizij_arora_host::profile::profiles_json();
    let json =
        serde_json::to_string(&list).map_err(|e| JsValue::from_str(&format!("profiles: {e}")))?;
    js_sys::JSON::parse(&json)
}

/// One shipped profile in full — every path it declares, with its type,
/// range, default, and standard metadata. `null` for an unknown id (see
/// [`profiles`]).
///
/// `rig_prefix` (e.g. `rig/quori_latest/`) addresses a face-scoped profile
/// to one face's store; a device-scoped profile is returned as is, whatever
/// the prefix. Pass an empty string for the portable form the registry ships.
#[wasm_bindgen(js_name = profile)]
pub fn profile(id: &str, rig_prefix: &str) -> Result<JsValue, JsValue> {
    match vizij_arora_host::profile::profile(id) {
        Some(declared) => {
            let json = serde_json::to_string(&declared.with_rig_prefix(rig_prefix))
                .map_err(|e| JsValue::from_str(&format!("profile {id}: {e}")))?;
            js_sys::JSON::parse(&json)
        }
        None => Ok(JsValue::NULL),
    }
}

/// The skills Vizij ships (the look_at gaze skill, …) as a JS array of
/// `{ id, title, description, parameters }` — the introspectable list an
/// authoring app's Skills menu and a device's actions view offer.
#[wasm_bindgen(js_name = skills)]
pub fn skills() -> Result<JsValue, JsValue> {
    let list = vizij_arora_host::skills::skills_json();
    let json =
        serde_json::to_string(&list).map_err(|e| JsValue::from_str(&format!("skills: {e}")))?;
    js_sys::JSON::parse(&json)
}

/// A skill's canonical fragment graph as a JS object, ready to embed as the
/// face's `skill::<id>` override. Face-independent by construction (its
/// placeholder `task/*` paths are rewritten per run at graft time), so unlike
/// a mapping it takes no rig prefix. `null` for an unknown id (see
/// [`skills`]).
#[wasm_bindgen(js_name = skillSource)]
pub fn skill_source(id: &str) -> Result<JsValue, JsValue> {
    match vizij_arora_host::skills::skill_source(id) {
        Some(spec) => {
            let json = serde_json::to_string(&spec)
                .map_err(|e| JsValue::from_str(&format!("skill {id}: {e}")))?;
            js_sys::JSON::parse(&json)
        }
        None => Ok(JsValue::NULL),
    }
}

/// Decode a `modules` argument: a JS array of `{ headerJson: string,
/// wasmBytes: Uint8Array }` into the guest modules a device builder loads.
/// `None` means no modules.
fn parse_modules(modules: Option<js_sys::Array>) -> Result<Vec<face::GuestModule>, JsValue> {
    let Some(modules) = modules else {
        return Ok(Vec::new());
    };
    modules
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let header_json = js_sys::Reflect::get(&entry, &JsValue::from_str("headerJson"))?
                .as_string()
                .ok_or_else(|| {
                    JsValue::from_str(&format!("modules[{i}].headerJson must be a string"))
                })?;
            let header = serde_json::from_str(&header_json).map_err(|e| {
                JsValue::from_str(&format!(
                    "modules[{i}].headerJson is not a module header: {e}"
                ))
            })?;
            let bytes: js_sys::Uint8Array =
                js_sys::Reflect::get(&entry, &JsValue::from_str("wasmBytes"))?
                    .dyn_into()
                    .map_err(|_| {
                        JsValue::from_str(&format!("modules[{i}].wasmBytes must be a Uint8Array"))
                    })?;
            Ok((header, bytes.to_vec()))
        })
        .collect()
}

/// The composed behavior graph of a Vizij's bundle — the composition the native
/// `vizij` app deploys and [`load`] installs: the bundle's base graphs,
/// its embedded standard mappings (each suppressing the built-in of the same
/// id — an embedded copy is the author's pinned override), the built-in
/// ROS4HRI mapping when asked for, then the selected program. The returned
/// spec is ready for [`VizijRuntime::from_graph`] or
/// [`loadGraph`](VizijRuntime::load_graph), so an exported GLB can be deployed
/// and verified without a Vizij on screen.
///
/// `gltf_json` is the GLB's glTF JSON document (its `VIZIJ_bundle` read from
/// the root or a node extension). `options_json`, all fields optional:
/// - `graphs`: base kinds to compose — default `rig`, `pose-driver`, `pose`,
///   `standard-adaptation` (the native default);
/// - `program`: `"auto"` (default), `"none"`, or a program id;
/// - `ros4hri`: compose the built-in ROS4HRI mapping — default `false`: a
///   face speaks the vizij standard (`standard/vizij/*`), and ROS4HRI is the
///   profile a ROS robot asks for (the native app composes it unless
///   `--no-ros4hri`);
/// - `animations`: compose the animation source — default `false`; a device
///   built by [`load`] or [`VizijRuntime::from_graph`] always links the
///   animation module, so the source dispatches there.
#[wasm_bindgen(js_name = composeVizij)]
pub fn compose_vizij(gltf_json: &str, options_json: Option<String>) -> Result<JsValue, JsValue> {
    use vizij_arora_host::ros4hri;

    let bundle = gltf_bundle(gltf_json)?;
    let options: serde_json::Value = match options_json.as_deref() {
        None | Some("") => serde_json::Value::Null,
        Some(json) => serde_json::from_str(json)
            .map_err(|e| JsValue::from_str(&format!("options JSON: {e}")))?,
    };
    let wanted: Vec<String> = match options.get("graphs").and_then(serde_json::Value::as_array) {
        Some(kinds) => kinds
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect(),
        None => ["rig", "pose-driver", "pose", "standard-adaptation"]
            .map(str::to_string)
            .to_vec(),
    };
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let program = match options.get("program").and_then(serde_json::Value::as_str) {
        None | Some("auto") => ProgramSelect::Auto,
        Some("none") => ProgramSelect::None,
        Some(id) => ProgramSelect::Id(id.to_string()),
    };
    let mut mappings = Vec::new();
    if options
        .get("ros4hri")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        mappings.push(ros4hri::ros4hri_source(&bundle.rig_prefix()));
    }
    let with_animations = options
        .get("animations")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let spec = bundle
        .compose(&wanted, &program, with_animations, &mappings)
        .map_err(|e| JsValue::from_str(&format!("compose: {e}")))?;
    let json = serde_json::to_string(&spec)
        .map_err(|e| JsValue::from_str(&format!("composed spec: {e}")))?;
    js_sys::JSON::parse(&json)
}

/// The store key each of `channels` drives on the Vizij whose glTF JSON
/// document is `gltf_json` (its `VIZIJ_bundle` read as [`compose_vizij`]
/// reads it), without loading it: each animation track channel resolved
/// through the bundle's rig ([`vizij_arora_host::ChannelKeys`]), the keys
/// [`VizijRuntime::module_animation`] gives the tracks of that Vizij once
/// loaded — one key per channel, in order. What a page drives on a device
/// with no Vizij ([`VizijRuntime::from_graph`] over [`compose_vizij`]'s
/// graph) to move it as the loaded Vizij's animations do. An error for a
/// document that carries no `VIZIJ_bundle`.
#[wasm_bindgen(js_name = channelKeys)]
pub fn channel_keys(gltf_json: &str, channels: Vec<String>) -> Result<Vec<String>, JsValue> {
    let keys = gltf_bundle(gltf_json)?.channel_keys();
    Ok(channels.iter().map(|channel| keys.key(channel)).collect())
}

/// The `VIZIJ_bundle` of a glTF JSON document, on its root or on a node.
fn gltf_bundle(gltf_json: &str) -> Result<vizij_arora_host::Bundle, JsValue> {
    let gltf: serde_json::Value = serde_json::from_str(gltf_json)
        .map_err(|e| JsValue::from_str(&format!("glTF JSON: {e}")))?;
    vizij_arora_host::Bundle::from_gltf_json(&gltf)
        .ok_or_else(|| JsValue::from_str("the document carries no VIZIJ_bundle"))
}

/// The passthrough proof graph (`input` path → `output` path), as spec JSON.
fn passthrough_json(input: &str, output: &str) -> String {
    serde_json::json!({
        "nodes": [
            { "id": "in",  "type": "input",  "params": { "path": input } },
            { "id": "out", "type": "output", "params": { "path": output } }
        ],
        "edges": [
            { "from": { "node_id": "in" }, "to": { "node_id": "out", "input": "in" } }
        ]
    })
    .to_string()
}
