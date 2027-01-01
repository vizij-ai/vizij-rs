# ROS4HRI support

Vizij ships official support for [ROS4HRI](https://wiki.ros.org/hri), the ROS 2
human-robot-interaction standard, as a **profile and a mapping** (see
[profiles and mappings](profiles-and-mappings.md)): the `ros4hri` profile
declares the face-command interface — the `standard/ros4hri/*` keys and their
types — and the ROS4HRI mapping is the graph that implements it in terms of
the [Vizij face standard](face-standard.md), so a ROS4HRI face command drives
any compliant Vizij face.

Support spans both ROS4HRI planes:

- **Topics** — the face-command vocabulary (expressions, gaze, visemes,
  closed captions) lands on the `ros4hri` profile's `standard/ros4hri/*`
  keys through typed topic endpoints, and the device reports its health on
  [`/diagnostics`](#diagnostics).
- **The skill plane** — the device serves ROS4HRI's gaze skill as a native
  ROS 2 action server, [`/skill/look_at`](#the-look_at-skill)
  (`interaction_skills/LookAt` — the standard's only action; `set_expression`
  is, per the standard, a topic).

## How it fits together

```
ROS4HRI topics ──(typed bridge endpoints)──▶ standard/ros4hri/* store keys   (the ros4hri profile)
                                                    │
                                             the ros4hri mapping graph
                                                    │
                                             standard/vizij/* controls        (the vizij-face profile)
                                                    │
                                             the face's own rig graph ──▶ morphs / bones

/skill/look_at action ──(bridge skill plane)──▶ look_at task run ──▶ standard/ros4hri/gaze/* keys
```

The mapping is one layer in that chain: it consumes the `ros4hri` profile — the
`standard/ros4hri/*` keys a bridge writes — and produces the `vizij-face`
profile, the `standard/vizij/*` controls. It is asset-independent — it only
writes standard control paths; what an expression or a viseme *looks like*
stays with the face.

> **The ROS side lives in
> [`arora-bridge-ros2`](https://github.com/semio-ai/arora-sdk/tree/main/crates/arora-bridge-ros2),
> not this repo.** Its `ExposureProfile::ros4hri()` preset subscribes the typed
> face topics `/skill/set_expression` and `/robot_face/look_at` and routes their
> fields onto these keys,
> publishes the [face image](#driving-a-key-from-ros-2) on
> `/robot_face/image_raw[/compressed]` and [what the face is
> saying](#speaking-through-the-standard-skill) on `/robot_face/speech`
> and the lip shape it is saying it with on `/robot_face/viseme`, takes
> [closed captions](#captions) on `/closed_captions`, publishes the device's
> [health](#diagnostics) on `/diagnostics`, and binds the [`/skill/look_at`](#the-look_at-skill) action. The `vizij`
> binary wires the preset when run with `--ros2` (`--no-ros4hri` leaves it
> out). The message
> vocabulary (`hri_msgs`, `geometry_msgs`, `interaction_skills`, …) ships as
> typed ROS 2 messages in
> [`arora-msgs-ros2`](https://github.com/semio-ai/arora-sdk/tree/main/crates/arora-msgs-ros2).
> Without a bridge, drive the keys directly (any behavior or test can write
> them) — the mapping behaves identically regardless of who writes them.

## Choosing a client

Check `vizij --help` for `--ros2`. The desktop release workflow enables
`studio` without a ROS backend. Build from source with one backend at a time.
For DDS, run the following with a face that maps the expression tier.

```bash
cargo run --locked -p vizij --features ros2-dds -- --glb face.glb --frame-rate 10 --ros2 quori
```

For Zenoh, use `ros2-zenoh` with the router setup below. The ROS4HRI preset is
active unless you pass `--no-ros4hri`. The typed topics below are absolute
names shared across the ROS domain. The namespace scopes the per-key topics.
Use a separate test graph with a single face before trying these commands.

| Native source | Locked arora-bridge-ros2 | Expression topic | ROS 2 message |
|---|---|---|---|
| vizij-v0.1.0 | 8.0.0 | `/robot_face/expression` | `hri_msgs/msg/Expression` |
| vizij-v0.2.0 | 10.2.0 | `/skill/set_expression` | `interaction_skills/msg/SetExpression` |
| vizij-v1.0.0 | 11.1.0 | `/skill/set_expression` | `interaction_skills/msg/SetExpression` |
| This source snapshot | 11.3.0 | `/skill/set_expression` | `interaction_skills/msg/SetExpression` |

These are source lockfiles for ROS-enabled builds. Check the actual
subscriber and message type with `ros2 topic info -v`. Bridge 9 changed both
the name and message structure. A name remap alone leaves incompatible
types. Keep an existing client with its working host until its replacement
has passed the same expression and release checks. On a separate test
graph with the previous bridge 8 host, a comparable request and release use

```bash
ros2 topic info -v /robot_face/expression
ros2 topic pub --once /robot_face/expression hri_msgs/msg/Expression \
  "{expression: 'happy', valence: 0.0, arousal: 0.5}"
# Observe the expression before releasing it.
ros2 topic pub --once /robot_face/expression hri_msgs/msg/Expression \
  "{expression: '', valence: 0.0, arousal: 0.0}"
```

**Check intensity separately from the topic.** The native 0.1.0 source
uses `vizij-arora-host` 4.0.0, which shows a named expression at full
strength. [Host 5.2.0](../crates/interop/vizij-arora-host/CHANGELOG.md)
uses arousal clamped to [0, 1]. A name with arousal left at zero can now
produce no visible expression. Both behaviors existed with bridge 8.
Compare the previous face with a full, half and zero request before choosing
a conversion. The native 0.2.0 and 1.0.0 sources already use arousal.

For a publisher using the earlier message, wrap the complete
`hri_msgs/msg/Expression` as the `expression` member of the new message.
In Python, with both interface packages available, the conversion is

```python
from copy import deepcopy
from interaction_skills.msg import SetExpression

def wrap_expression(previous, *, legacy_full_strength):
    command = SetExpression()
    command.meta.caller = "vizij_expression_client"
    command.meta.priority = 128
    command.expression = deepcopy(previous)
    if legacy_full_strength and previous.expression:
        command.expression.arousal = 1.0
    return command
```

Use `legacy_full_strength=True` only for a producer that expects every
named expression at full strength. Set it to `False` for a producer that
already uses arousal. Both settings preserve unnamed affect blends and the
empty-name, zero-valence, zero-arousal release. Keep the previous host if
the producer's intent is unknown.

Publish the result once on the new topic using its new type. Avoid sending
both versions to the same device. The current Vizij route reads only the
three nested expression fields. It uses arousal for named intensity.
Confidence and priority do not scale it.

With the current interfaces installed, try a half-strength smile, wait for
the face to settle, then clear the name and both affect values. Check the
face image and the mapped pose at each step. If the keys change but the
face does not, check the rig's expression mapping.

```bash
ros2 topic info -v /skill/set_expression
ros2 topic pub --once /skill/set_expression interaction_skills/msg/SetExpression \
  "{expression: {expression: 'happy', valence: 0.0, arousal: 0.5}}"
# Observe the expression before releasing it.
ros2 topic pub --once /skill/set_expression interaction_skills/msg/SetExpression \
  "{expression: {expression: '', valence: 0.0, arousal: 0.0}}"
```

Bridge 10 removed `/expressive_face/look_at`. Check gaze publishers against
`/robot_face/look_at` (`geometry_msgs/msg/PointStamped`) or use the
`/skill/look_at` action for tracking, cancellation and reset. Use typed
`/tts/viseme` or `/tts/visemes` messages for lip timing.

## The `standard/ros4hri/*` key contract

The `ros4hri` profile — what a bridge (or a test) writes. Device-scoped: one
instance per device, shared by every face. The typed declaration is
[`profiles/ros4hri.json`](../crates/interop/vizij-arora-host/profiles/ros4hri.json)
(`vizij-bundle profiles` lists it, `@vizij/runtime`'s `profile("ros4hri")`
serves it); this table summarizes it.

| Key | Type | ROS4HRI source | Meaning |
|---|---|---|---|
| `standard/ros4hri/expression/name` | string | `SetExpression.expression.expression` | selects the named expression |
| `standard/ros4hri/expression/valence` | f32 `[-1,1]` | `SetExpression.expression.valence` | blends named weights by circumplex proximity when no name is set |
| `standard/ros4hri/expression/arousal` | f32 `[-1,1]` | `SetExpression.expression.arousal` | named intensity clamped to [0, 1], otherwise affect |
| `standard/ros4hri/gaze/target` | vec3 (m) | a look-at point (face frame: x forward, y left, z up) | per-eye gaze with vergence |
| `standard/ros4hri/gaze/frame` | string | the look-at point's frame id | consumed by the `look_at` skill, not the mapping |
| `standard/ros4hri/viseme` | u8 `[0,14]` | `hri_msgs/Viseme.value`, from `/tts/viseme` or `/tts/visemes` | the lip shape at the audio playhead — each new code plays through `play_viseme` (see Lips below) |
| `standard/ros4hri/viseme/time` | f32 | `hri_msgs/Viseme.time` | seconds into speech, distinguishes repeated shapes |
| `standard/ros4hri/viseme/duration` | f32 | `hri_msgs/Viseme.duration` | hold in seconds |
| `standard/ros4hri/caption/text` | string | `hri_actions_msgs/ClosedCaption.text`, from `/closed_captions` | the caption to show — relayed to the face's caption (see Captions below) |
| `standard/ros4hri/caption/speaker` | string | `hri_actions_msgs/ClosedCaption.speaker_id` | who says it, `__system__` for the robot itself |
| `standard/ros4hri/speech/text` | string | *published* as `/robot_face/speech` (`std_msgs/String`) | the utterance being spoken, empty at rest — relayed from the face's speech state (see Speech below) |
| `standard/ros4hri/speech/viseme` | string | *published* as `/robot_face/viseme` (`std_msgs/String`) | the lip shape being spoken, a Vizij standard shape name, `sil` at rest — relayed from the face's current viseme (see Speech below) |

## Per-channel behaviour

- **Expression** — a non-empty `expression/name` selects the named weight at
  the commanded arousal clamped to [0, 1].
  Otherwise `valence`/`arousal` blend the named weights by proximity to each
  expression's circumplex anchor. Weights are smoothed and written to
  `standard/vizij/expression/<name>` for ROS4HRI's 25 names; the standard's
  expressions beyond them (`concerned`, `sleepy`) have no ROS4HRI name and are
  left to other writers.
- **Gaze** — `gaze/target` maps to per-eye positions with vergence and a
  center fallback for targets at or behind the face plane (x ≤ 0.1 m). The
  eyes are the face's: the mapping reads the face's
  [eye spacing and gaze range](face-standard.md#settings) under its prefix,
  turns each eye toward the target from its own centre, and maps an angle of
  ±range onto an eye position of ±1 — the incumbent's 6 cm and ±0.78 rad for
  a face that authors neither. It reads each within the span the profile
  declares: the spacing from 0 and the range in [0.01, 0.9] rad — its
  arctangent, a rational approximation accurate to 1 % up to 0.8 rad, peaks
  at 0.94 rad, so a wider range would leave the eyes short of their travel's
  end.
- **Lips** — played, never written by the mapping. The face's lipsync is
  the viseme players' ([skills](skills.md): `play_viseme`, `say`), which
  write the face standard's viseme weights themselves; a mapping writing
  them too would compete with a run every tick, and the loser's motion
  would vanish. So the mapping turns the stream into players: each new
  `viseme` code — the shape a TTS node streams on `/tts/viseme` or
  `/tts/visemes` — spawns a `play_viseme` run of that shape at full weight
  (a [spawn node](#the-viseme-channel-is-a-spawn)), which takes over from the
  run before it, and `sil` is a run that drives no shape, so the lips settle
  at rest. A stream and the device's own `say` then share the lips the way
  players do. Text is not commanded
  through a topic either: speaking is the [`/skill/say`
  action](#speaking-through-the-standard-skill), which is what produces the
  visemes.
- **Speech** — the other direction: the face's speech state, per face, is
  relayed as is to device-scoped keys the bridge publishes.
  - The utterance a `say` run is speaking (`standard/vizij/speech`) goes to
    `speech/text`, on `/robot_face/speech`. It is empty before the audio
    starts and once it ends, so a subtitle appears and clears with the voice.
  - The current viseme (`standard/vizij/viseme`) goes to `speech/viseme`, on
    `/robot_face/viseme`: the shape whichever player is driving the lips, a
    `say` run or a streamed viseme, `sil` at rest. One topic follows the lips
    of the whole robot, without knowing the face id. It is the standard's
    shape name rather than an `hri_msgs/Viseme`: the face reports the shape,
    and a stream's time and duration are not part of its state.
- **Captions** — relayed as is: `caption/text` and `caption/speaker` go to
  the face's caption (`standard/vizij/caption/{text,speaker}`), which the
  view shows over the face (see [Captions](#captions)).
- **Blink** — an idle generator (≈8 s cycle, deterministically jittered, 0.2 s
  parabolic pulse) drives the eyelids. The `asleep` expression closes them and
  inhibits the blink in proportion to its weight.

All continuous channels pass through a ~200 ms exponential smoother — the
incumbent ROS4HRI face's dynamics. The smoothing, the blink's cadence and the
circumplex belong to the mapping, not the face: how a ROS4HRI command plays
out in time and which expressions an affect names are the same on every face,
while the eyes it aims are each face's own.

### The viseme channel is a spawn

The mapping never writes a lip key. Its viseme channel is one `spawn` node
(a node kind of `vizij-graph-core`). A streamed `hri_msgs/Viseme` lands as
three keys in one change: its code on `standard/ros4hri/viseme`, its `time`
(seconds into the utterance) on `standard/ros4hri/viseme/time`, and its
`duration` (seconds the shape is held) on `standard/ros4hri/viseme/duration`.

When the code or the duration changes, or the time does, the spawn node asks
the interpreter for a `play_viseme` run, served once the step's evaluation is
done:

- **The shape** is the one the code indexes, at full weight.
- **The duration** holds the shape: the weight ramps in over 80 ms, holds
  until the duration has passed since the start, and ramps out over 150 ms.
  A duration of 0, which is what a stream that gives none leaves, holds for
  the default 330 ms.
- **The time** tells one viseme from the next. Two consecutive `PP` visemes
  at different times are two runs, so the shape plays again.

`play_viseme` is exclusive, so the new run halts the one before and the
crossfade carries over from wherever the lips are.

The graph keeps no handle on these runs, so they are the graph's own: when
one ends, its fragment is pruned and its keys under `arora/tasks/…` are
unset. A stream spawning about ten runs a second leaves nothing in the store.

What follows from a key-driven channel:

- **A run starts on arrival.** The time identifies a viseme, but the run
  plays it when it lands, not at that time in the utterance, so a sequence
  sent ahead of the audio is not played out on its own schedule. A
  `hri_msgs/Visemes` lands its first viseme only.
- **The first viseme a device reads only sets the baseline.** A face loaded
  mid-utterance starts lipsyncing at the next one.

## Captions

A closed caption on `/closed_captions` (`hri_actions_msgs/ClosedCaption`,
reliable like every command topic) lands its `text` and `speaker_id` on
`standard/ros4hri/caption/{text,speaker}` in one change, and the mapping
relays them to the [face standard's caption](face-standard.md#caption), which
the view draws over the face: in chunks of eight words, each held long
enough to read and queued behind the caption showing, blue when the speaker
is `__system__` (the robot itself) and white for anyone else — the incumbent
ROS4HRI face's rules. The caption is in every frame the view publishes, so
it shows on `/robot_face/image_raw[/compressed]` too.

```bash
ros2 topic pub --once /closed_captions hri_actions_msgs/msg/ClosedCaption \
  "{speaker_id: '__system__', text: 'Hello, I am a talking face.', locale: 'en_GB'}"
```

A caption is a value, not an event: the same caption sent twice in a row
shows once. `locale` is not read.

## Diagnostics

Exposed as ROS4HRI, the device publishes its health once a second on
`/diagnostics` (`diagnostic_msgs/DiagnosticArray`, reliable, as the ROS
diagnostics tooling subscribes): a `vizij: view` status with the rate the
view renders at, and a `vizij: face <id>` status per face with its id, its
[compliance level](#progressive-compliance) and every path its composition
writes from more than one source — a warning, since only the last writer's
motion shows. The view writes the report under the `diagnostics` key, the
whole message, and the ROS4HRI profile publishes it.

```bash
ros2 topic echo /diagnostics
```

reads, for the Quori demo face run headless:

```
header:
  stamp:
    sec: 1791807176
    nanosec: 222161000
  frame_id: ''
status:
- level: "\0"
  name: 'vizij: view'
  message: rendering at 8.8 Hz
  hardware_id: ''
  values:
  - key: frame_rate
    value: '8.8'
- level: "\0"
  name: 'vizij: face quori_latest'
  message: compliance L0
  hardware_id: quori_latest
  values:
  - key: face_id
    value: quori_latest
  - key: compliance_level
    value: L0
```

## Speaking through the standard skill

With the ROS4HRI exposure profile, the device serves ROS4HRI's speech skill —
`/skill/say`, `communication_skills/action/Say` — bound to its `say` task run:
the goal's `input` is the utterance, and the feedback streams the viseme the
mouth is making as the audio plays, in the two fields Vizij adds after the
standard's own `feedback` (`string viseme`, `float32 intensity`; `sil` at
zero when the mouth is at rest). A client built from the vendored definition
(`arora-msgs-ros2`'s `msgs/communication_skills/Say.action`) drives it with
the standard tooling:

```bash
ros2 action send_goal /skill/say communication_skills/action/Say \
  "{meta: {priority: 128}, input: 'Hello, I am a talking face.'}" --feedback
```

and reads, as the face speaks:

```
Goal accepted with ID: …
Feedback:
    feedback: {data_bool: false, data_int: 0, data_float: 0.0, data_str: ''}
viseme: kk
intensity: 1.0
…
Goal finished with status: SUCCEEDED
```

`person_id` and `group_id` address an audience a face has no notion of, and
the goal carries no voice, so the provider's default speaks. The skill is
exclusive: a new goal takes the lips over and the preempted one ends as a
failed goal. The extension to the standard's feedback is recorded as a
departure from upstream in `arora-msgs-ros2`'s README.

While the audio plays, the utterance is also published on `/robot_face/speech`
(`std_msgs/String`, best-effort like every state topic) for subtitles — from
the moment playback starts, whether or not synthesis had finished, and an
empty string once it ends:

```bash
ros2 topic echo --qos-reliability best_effort /robot_face/speech
```

The lip shape follows on `/robot_face/viseme`, a standard shape name (`aa`,
`PP`, …) for each viseme and `sil` once the lips are at rest:

```bash
ros2 topic echo --qos-reliability best_effort /robot_face/viseme
```

This is exercised end to end, from `rclpy` on Jazzy with `rmw_zenoh`, by the
manual test in [`crates/vizij/tests/ros4hri/`](../crates/vizij/tests/ros4hri/README.md).

## Driving a key from ROS 2

With the bridge attached (`vizij --ros2 <namespace>`), an input the
composition reads and no graph writes is a **free input**. Scalar controls
such as valence and arousal are available at `/<namespace>/keys/<path>`
as `std_msgs/msg/Float32`. Check the published interface for each type.
A typed endpoint can be the only route for a non-scalar input. The
keys are **device-global**:
the mapping prefixes only the face's paths (`rig/<faceId>/standard/vizij/…`),
never the ROS4HRI keys it reads, so the topic carries no face id. The store keeps the last
value, so one message holds a shape until the next one.

With the name cleared and arousal at zero, set positive valence, then
release it (the device runs as `vizij --ros2 quori`; `--once` waits for the
device's subscription to match, then sends one message):

```bash
ros2 topic pub --once /quori/keys/standard/ros4hri/expression/valence \
  std_msgs/msg/Float32 "{data: 0.8}"
ros2 topic pub --once /quori/keys/standard/ros4hri/expression/valence \
  std_msgs/msg/Float32 "{data: 0.0}"
```

What happens on the device: with no expression name set, the mapping blends
the named expressions by the commanded affect's proximity to each one's
circumplex anchor. Check the resulting blend and the return to
neutral at rest. Its exponential smoother (half-life 0.14 s — a ≈200 ms time
constant) carries the weight to
`rig/<faceId>/standard/vizij/expression/happy`, and the face's own graphs map
that onto its rig. A face without the expression tier moves nothing —
`vizij-bundle validate` reports which tiers a face covers. For a typed command, use
[`/skill/set_expression`](#choosing-a-client) to set all three expression keys together.

The lips can be driven this way — each of the fifteen viseme weights is a
free input at `/<namespace>/keys/rig/<faceId>/standard/vizij/viseme/<shape>`
(the face's rig reads them under its prefix), so a producer with its own
timing writes them raw — but a viseme is a played thing, not a level: the
envelope and the crossfade are otherwise the viseme players'
([skills](skills.md)), and a running player writes every weight each tick.
Their state is a published key: while a `play_viseme` or `say` run drives
the lips, `rig/<faceId>/standard/vizij/viseme` carries the current shape.
[Bring Your Own Visemes](https://github.com/vizij-ai/vizij-docs/blob/main/current_documentation/guidebook/deploy/bring-your-own-visemes.md) compares the entry points.

Watch it land: the device publishes every key it writes on the same plane,
so the face's controls and its rendered frames are topics too:

```bash
ros2 topic echo /quori/keys/rig/quori_latest/standard/vizij/expression/happy
ros2 topic echo /quori/keys/rig/quori_latest/standard/vizij/viseme
ros2 topic hz /robot_face/image_raw/compressed   # once its frames are on, below
```

Scalar keys publish as the `std_msgs` type of their value (the face's
controls are `Float32`).

The rendered frame is a `sensor_msgs` image on its own topic rather than
under `/keys/`, because the value the view writes is already that message
and the ROS4HRI exposure profile publishes it as such. The frame's transport
is its key: `--frame-format png` (the default) writes `display/face/compressed`,
a `sensor_msgs/CompressedImage` the profile publishes on
`/robot_face/image_raw/compressed`; `--frame-format raw` writes `display/face`,
a `sensor_msgs/Image` on `/robot_face/image_raw`. The names are the
`image_transport` pair PAL OS documents for the robot face, so `rqt_image_view`
and the rest of the ROS image tooling display the face without a republisher.
Each frame is stamped in the face's own TF frame — its id from the GLB
(`quori_latest`), or `--frame-id`.

Frames are off at startup, with a window or headless. Their rate is the
device's input `display/face/frame_rate` (`F64`, frames per second, at most
30): `--frame-rate` is the rate it starts at (`--headless --frame-rate 2` for
a slow stream), and a client turns the frames on, off or to another rate by
writing it. It is an input like the face's, so the ROS 2 bridge subscribes it
as the `std_msgs` type of its declared type: a ROS client sets it by
publishing a `std_msgs/Float64` on `/<namespace>/keys/display/face/frame_rate`
(`/quori/keys/display/face/frame_rate` above) before it reads the image
topics. A write takes effect on the next step, and
a rate out of range reads back as the rate held. A device under `--ros2
--no-ros4hri` publishes no frame and has no such key: with no profile to type
the frame key, a frame would ride the scalar plane as a `std_msgs/String`.

Two consequences worth knowing:

* **The image topic is absolute, so `--ros2 <namespace>` does not move it.**
  That is the point of a well-known name — a consumer finds the face without
  being told where it is — but it means two faces on one ROS graph publish to
  the same topic. Run them on separate domains (`--ros2 :<domain>`), or turn
  on the frames of one of them only.
* **The frame is a ROS message, not a self-describing record.** Its fields are
  the registry's ids, so a consumer needs the `sensor_msgs` definition to read
  it — every ROS tool has it, and nothing else reads the frame keys today. A
  `CompressedImage` also carries no width or height; the dimensions are inside
  the PNG.

### With rmw_zenoh

The `ros2-zenoh` build feature swaps the bridge's RMW backend for the
rmw_zenoh-compatible one. Like rmw_zenoh itself it needs a running router and
reads the same environment: point the device at the router and it joins the
ROS graph of every rmw_zenoh node connected there.

```bash
# the ROS side (any host, e.g. a container with port 7447 published)
export RMW_IMPLEMENTATION=rmw_zenoh_cpp
ros2 run rmw_zenoh_cpp rmw_zenohd &

# the device
ZENOH_CONFIG_OVERRIDE='mode="client";connect/endpoints=["tcp/127.0.0.1:7447"]' \
  vizij --glb face.glb --headless --ros2 quori --frame-rate 2
```

**Joining a real ROS4HRI graph, on Linux.** A native `ros2` CLI, `rclpy`/
`rclcpp` node, or `rqt` needs the ROS4HRI skill interfaces
(`std_skills`, `communication_skills`, `interaction_skills`, `hri_msgs`)
installed to resolve `/skill/look_at`, `/skill/say` and the face image's
types — and `hri_actions_msgs` and `diagnostic_msgs` for `/closed_captions`
and `/diagnostics`, which Jazzy ships as `ros-jazzy-hri-actions-msgs` and
`ros-jazzy-diagnostic-msgs` — without them, `ros2 action send_goal` has nothing to autocomplete
and no message to encode the goal with. Build them from the same vendored
definitions the bridge serves (so the two sides never drift), once:

```bash
sudo apt install ros-jazzy-rmw-zenoh-cpp ros-jazzy-rosidl-default-generators \
  ros-jazzy-action-msgs ros-jazzy-geometry-msgs python3-colcon-common-extensions \
  ros-jazzy-hri-actions-msgs ros-jazzy-diagnostic-msgs

crates/vizij/tests/ros4hri/build-workspace.sh ~/ros4hri_ws
source ~/ros4hri_ws/install/setup.bash
```

Then, in one shell each:

```bash
# the router — once per graph, any host every node can reach
export RMW_IMPLEMENTATION=rmw_zenoh_cpp
ros2 run rmw_zenoh_cpp rmw_zenohd

# every other ROS4HRI node — rclpy/rclcpp nodes, the `ros2` CLI, rqt — needs
# only RMW_IMPLEMENTATION set; rmw_zenoh finds the local router by its own
# discovery, the way it always does
export RMW_IMPLEMENTATION=rmw_zenoh_cpp

# the device: point it at the router explicitly — the bridge's Zenoh session
# does not scout for one on its own, unlike a full rmw_zenoh node
cargo build --locked -p vizij --features ros2-zenoh --bins
ZENOH_CONFIG_OVERRIDE='mode="client";connect/endpoints=["tcp/127.0.0.1:7447"]' \
  ./target/debug/vizij --glb face.glb --headless --ros2 quori --frame-rate 2
```

Verify from a fourth shell (`RMW_IMPLEMENTATION=rmw_zenoh_cpp`, nothing else):

```bash
ros2 action list -t   # /skill/look_at [interaction_skills/action/LookAt], /skill/say [...]
ros2 topic echo --once --qos-reliability best_effort /robot_face/image_raw/compressed
ros2 action send_goal /skill/look_at interaction_skills/action/LookAt \
  "{meta: {priority: 128}, policy: 'glance', target: {header: {frame_id: face}, point: {x: 1.0, y: 0.3, z: 0.1}}}"
```

Every node on the graph must agree on the domain: `--ros2 quori:5` sets it on
the device (`--ros2 quori` alone is domain 0); `ROS_DOMAIN_ID` sets it
everywhere else, the way it always does under rmw_zenoh.

**Already have a ROS4HRI workspace?** `std_skills`, `interaction_skills` and
`hri_msgs` are byte-for-byte the real `ros4hri` org packages
([arora-msgs-ros2](https://github.com/semio-ai/arora-sdk/tree/main/crates/arora-msgs-ros2#departures-from-upstream)) —
if it already builds them, source it and skip `build-workspace.sh` for those
three. `communication_skills` is the one exception: its `Say` action's
Feedback carries Vizij's `viseme`/`intensity` extension, so a plain upstream
copy still accepts and completes a `say` goal (`Goal`/`Result` are unchanged)
but silently delivers no feedback — the goal looks fine, the face never
speaks with it. Build only that one, and source it *after* the existing
workspace so it shadows any plain copy:

```bash
crates/vizij/tests/ros4hri/build-workspace.sh --only communication_skills ~/vizij_comm_ws
source ~/existing_ros4hri_ws/install/setup.bash   # first: everything else
source ~/vizij_comm_ws/install/setup.bash          # last: the extended Say
```

`crates/vizij/tests/ros4hri/` runs this same setup end to end, against a
container, driven by a real `rclpy` client (`say-feedback.sh`,
`look-at.sh`) — the harness `build-image.sh` stages the same interfaces into
a Docker image instead of a local workspace.

## The `look_at` skill

The gaze skill is one of the device's [skills](skills.md); this section is
its ROS4HRI binding.

With the ROS 2 bridge attached, the device serves ROS4HRI's gaze skill as a
standard ROS 2 action server on **`/skill/look_at`**
(`interaction_skills/LookAt`). The goal is the standard's:
`meta` (`std_skills/Meta`: caller + priority), `policy`, and `target`
(`geometry_msgs/PointStamped`).

```bash
ros2 action send_goal /skill/look_at interaction_skills/action/LookAt \
  "{meta: {priority: 128}, policy: '', target: {header: {frame_id: face}, point: {x: 1.0, y: 0.3, z: 0.1}}}"
```

| Policy | Behaviour |
|---|---|
| *(empty)* | track `target` continuously; runs until cancelled or preempted |
| `glance` | look at `target`, then succeed once the gaze settles (~0.6 s dwell) |
| `reset` | return the gaze to rest, then succeed once settled |
| `random`, `social`, `auto` | not implemented — the goal aborts with `ROS_ENOTSUP` (134) |

Semantics, per the standard:

- **One active goal per skill.** A new goal with `meta.priority` at or above
  the active one **preempts it** (the preempted goal returns `ROS_EINTR`, 4);
  a lower-priority goal is rejected at `send_goal`.
- **Cancel** halts the run; the result carries `ROS_ECANCELED` (125). Success
  is `ROS_ENOERR` (0).
- To move a tracked target, send a new goal at the same (or higher) priority:
  it replaces the active one, which returns `ROS_EINTR`.

The behavior itself is not compiled in — it is a **graph fragment asset**
([`skills/look_at.json`](../crates/interop/vizij-arora-host/skills/look_at.json)
in `vizij-arora-host`), grafted into the device's graph per run. Like the
mapping, it is canonical JSON: regenerable (`vizij-bundle export-skill
look_at`), drift-tested, and **overridable per face** — a face GLB embedding a
`skill::look_at` graph entry runs its own copy instead of the built-in.
[`@vizij/runtime`](../npm/@vizij/runtime/README.md) exposes the registry
(`skills()`, `skillSource(id)`), and the vizij-web authoring app embeds and
edits skill fragments from **File → Skills**.

## Enabling the mapping

The mapping composes after a face's own graphs and before its animations,
programs and skills, so any of those overrides it on a path they share.

- **From the `vizij` binary** it is **on by default**; opt out with
  `--no-ros4hri`.
- **From [`@vizij/runtime`](../npm/@vizij/runtime/README.md)** it is opt-in:
  a page's face speaks the [face standard](face-standard.md)
  (`standard/vizij/*`) and composes the mapping only when it asks for it —
  `load(instance, glb, { ros4hri: true })`, or
  `composeVizij(gltf, { ros4hri: true })`.
- **From a library** it is opt-in: `vizij_arora_host::ros4hri::ros4hri_source(rig_prefix)`
  returns the composable graph source, or embed it into a face GLB so it travels
  with the asset (see below).
- **A face that embeds its own copy** (`standard::ros4hri`, see below) runs
  that copy instead: the embedded mapping is the author's pinned override of
  the shipped one, always composed, and the built-in of the same id is not
  composed for that face. Other mappings are unaffected — the suppression is
  per mapping id. A face whose eyes differ from the incumbent's needs no
  copy: it authors its [eye settings](face-standard.md#settings), which the
  shipped mapping reads.

## Embedding and editing the mapping

The mapping graph is a canonical JSON asset,
[`mappings/ros4hri.json`](../crates/interop/vizij-arora-host/mappings/ros4hri.json).
Rust reads it (and regenerates it from the node-graph builder; a test fails if
the committed file drifts), so it is programmatically available *and* separately
editable and exportable.

The asset reads by channel. Node ids are hierarchical: `in/…` are the keys
it consumes — the `ros4hri` profile's, and the face's speech state and eye
settings — `out/…` the `vizij-face` controls it
produces (named by control, `out/expression/happy`, `out/left_eye/pos/x`),
and `expression/…`, `gaze/…`, `viseme/…`, `blink/…` the computation
of each channel — `expression/happy/kernel` is the circumplex weight of the
happy anchor, `gaze/left/yaw/atan` the left eye's yaw before normalization,
`blink/pulse` the idle pulse. Scalar constants are shared and named for their
value (`const/0.28`). Every node's id says what it holds; a diff of the asset
is a diff of the behavior.

- **Bundle it into a face** with
  [`vizij-bundle`](../crates/tools/vizij-bundle/README.md):
  `vizij-bundle add-standard face.glb --standard ros4hri -o out.glb` grafts the
  mapping under a stable id (`standard::ros4hri`), re-runnable to update in
  place. (The entry's `kind` is still spelled `standard-profile` on disk — see
  [profiles and mappings](profiles-and-mappings.md#mappings).)
- **From the web** the same asset is served by
  [`@vizij/runtime`](../npm/@vizij/runtime/README.md): `mappings()` lists the
  shipped mappings (the introspectable menu of what a face may opt into), and
  `mapping("ros4hri", rigPrefix)` returns the graph as an object for an
  authoring app to embed.
- **Reconcile it against the profiles** with `vizij-bundle surface`: the
  mapping reads 9 of the profile's 10 command keys (`gaze/frame` belongs to
  the `look_at` skill), and of the face standard's its 2 speech-state keys
  and its eye spacing and gaze range; it writes 33 of the face standard's 96
  inputs (the 15 viseme weights are written by the `play_viseme` runs it
  spawns; the muscle tier, the blink, the standard's gaze target (a point on
  the face's frame) and its weight, the expressions beyond ROS4HRI's and the
  conversation state have no ROS4HRI command the mapping reads; and the
  face's settings are the face's).

## Progressive compliance

A face implements the standard tiers it covers — gaze & lids (L0),
expressions (L1), visemes (L2), muscle (L3) — and the mapping, which drives
the gaze and expression tiers and spawns the runs that play visemes, degrades
to them.
`vizij-bundle validate --min-level <n>` reports and gates a face's coverage of
the `vizij-face` profile; it reports the conversation state and the
standard's gaze target and its weight without grading them.

## See also

- [Profiles and mappings](profiles-and-mappings.md) — the model this page
  instantiates.
- [The Vizij face standard](face-standard.md) — the `vizij-face` profile the
  mapping produces.
- [`vizij-bundle`](../crates/tools/vizij-bundle/README.md) — bundle, validate,
  and export profiles and mappings.
- [`arora-bridge-ros2`](https://github.com/semio-ai/arora-sdk/tree/main/crates/arora-bridge-ros2) —
  the bridge serving the typed endpoints and the skill plane
  (`ExposureProfile`, `ActionBinding`).
- [`arora-msgs-ros2`](https://github.com/semio-ai/arora-sdk/tree/main/crates/arora-msgs-ros2) —
  the ROS4HRI (`hri_msgs`, `interaction_skills`) message vocabulary as typed
  ROS 2 messages.
