//! Faces rendered from RobotData and driven by a host's values.
//!
//! The host supplies GLB bytes, values and a render target. This layer
//! interprets no behavior graph and owns no device or frame publisher.

use bevy::prelude::*;

pub use arora_visuals::value::Decoded as FaceValue;

/// How the authored face bounds fit its target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// Keep every part of the face visible, with letterboxing as needed.
    #[default]
    Contain,
    /// Fill the target, cropping the excess axis.
    Cover,
    /// Scale each axis to the target independently.
    Stretch,
}

/// The appearance and framing of one face.
#[derive(Component, Clone, Debug)]
pub struct FaceConfig {
    /// The target's clear color.
    pub background: Color,
    /// How the authored bounds fit the target.
    pub fit: Fit,
    /// Magnification after fitting, independently on each axis.
    pub zoom: Vec2,
    /// Ambient light intensity; diffuse materials use this divided by pi.
    pub ambient: f32,
}

impl Default for FaceConfig {
    fn default() -> Self {
        Self {
            background: Color::BLACK,
            fit: Fit::Contain,
            zoom: Vec2::ONE,
            ambient: std::f32::consts::FRAC_PI_2,
        }
    }
}

/// A host's change to a face. Values persist until the next write.
#[derive(Message)]
pub enum FaceCommand {
    /// Load a GLB's RobotData and scene under this id.
    Load { face: String, glb: Vec<u8> },
    /// Despawn the face and release its GLB.
    Unload { face: String },
    /// Write an animatable, or an element's named feature.
    SetValue {
        face: String,
        target: String,
        feature: Option<String>,
        value: FaceValue,
    },
    /// Render into the supplied image, or draw nothing when it is absent.
    SetTarget {
        face: String,
        target: Option<Handle<Image>>,
    },
    /// Set this face's framing and appearance.
    SetConfig { face: String, config: FaceConfig },
}

/// The result of loading one face.
#[derive(Message, Debug)]
pub enum FaceEvent {
    /// The scene is indexed and can receive values by animatable id.
    Loaded {
        face: String,
        animatables: Vec<(String, String)>,
    },
    /// The face could not be loaded.
    LoadFailed { face: String, error: String },
}

/// Installs the render-only face layer. The host chooses the GPU backend.
/// Face content uses layers from `first_layer` upward.
pub struct FaceLayerPlugin {
    pub first_layer: usize,
}

impl Plugin for FaceLayerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<FaceCommand>().add_message::<FaceEvent>();
    }
}
