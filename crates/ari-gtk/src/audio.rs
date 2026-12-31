//! Ari's sound on this computer, through GStreamer from PipeWire or
//! PulseAudio: the microphone, alerts and cues, and Ari's voice.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};

use ari_desktop_core::platform::{
    Audio, Heard, Held, Played, Player, SystemSound, VoiceFeed, VoicePlaying,
};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gtk4::glib;
use tracing::{info, warn};

use crate::echo_cancel::EchoCanceller;
use crate::mic::Mic;

const VOICE: &str = "appsrc name=src format=time ! tee name=split ! queue ! audioconvert ! audioresample name=resample";

/// What the speakers play, handed on as they play it: the sink keeps time.
const HEARD: &str = " split. ! queue ! audioconvert ! audioresample \
    ! audio/x-raw,format=S16LE,rate=16000,channels=1,layout=interleaved \
    ! appsink name=heard sync=true";

#[derive(Default)]
pub struct Sound {
    /// PipeWire's echo canceller, watched for.
    echo: OnceCell<EchoCanceller>,
    /// In a conversation the user can talk over Ari in.
    conversation: Cell<bool>,
    /// The output to play Ari's voice into instead of the default.
    sink: RefCell<Option<String>>,
}

impl Sound {
    /// Watch for PipeWire's echo canceller, which a conversation listens and
    /// speaks through.
    pub fn new() -> Self {
        let sound = Self::default();
        match EchoCanceller::watch(|present| info!(present, "echo canceller")) {
            Ok(echo) => {
                let _ = sound.echo.set(echo);
            }
            Err(error) => warn!(%error, "can't watch for an echo canceller"),
        }
        sound
    }
}

impl Audio for Sound {
    fn open_mic(&self, push: Heard) -> Result<Held, String> {
        let source = self
            .echo
            .get()
            .filter(|_| self.conversation.get())
            .and_then(EchoCanceller::source);
        let mic = Mic::open(source.as_deref(), push).map_err(|error| error.to_string())?;
        Ok(Box::new(mic))
    }

    fn conversation(&self, on: bool) {
        self.conversation.set(on);
        let echo = self.echo.get().filter(|_| on);
        *self.sink.borrow_mut() = echo.and_then(EchoCanceller::sink);
    }

    fn system_sound(&self, sound: SystemSound) -> Option<PathBuf> {
        theme_sound(match sound {
            SystemSound::Alarm => "alarm-clock-elapsed",
            SystemSound::Notification => "message-new-instant",
        })
    }

    fn play(&self, sound: &Path, volume: f32, over: Box<dyn Fn()>) -> Option<Box<dyn Player>> {
        match play(sound, f64::from(volume), over) {
            Ok(playing) => Some(Box::new(playing)),
            Err(error) => {
                warn!(%error, sound = %sound.display(), "the sound won't play");
                None
            }
        }
    }

    fn play_voice(
        &self,
        rate: u32,
        played: Played,
        over: Box<dyn Fn()>,
    ) -> Result<VoicePlaying, String> {
        voice(rate, self.sink.borrow().as_deref(), played, over)
    }
}

/// A pipeline playing, and the watch on its messages, which ends with it.
struct Playing {
    pipeline: gst::Element,
    _watch: gst::bus::BusWatchGuard,
}

impl Playing {
    /// Start `pipeline`, telling `heard` what it says of its end or trouble.
    fn start(
        pipeline: gst::Element,
        heard: impl Fn(gst::MessageView<'_>) + 'static,
    ) -> Result<Self, glib::BoolError> {
        let watch = pipeline
            .bus()
            .ok_or_else(|| glib::bool_error!("no bus"))?
            .add_watch_local(move |_, message| {
                heard(message.view());
                glib::ControlFlow::Continue
            })?;
        let playing = Self {
            pipeline,
            _watch: watch,
        };
        playing
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| glib::bool_error!("{error}"))?;
        Ok(playing)
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if let Err(error) = self.pipeline.set_state(gst::State::Null) {
            warn!(%error, "a sound wouldn't stop");
        }
    }
}

impl Player for Playing {
    fn again(&self) {
        if let Err(error) = self
            .pipeline
            .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO)
        {
            warn!(%error, "the sound wouldn't play again");
        }
    }
}

/// Play the file `sound` at `volume`, calling `over` each time it ends.
fn play(sound: &Path, volume: f64, over: Box<dyn Fn()>) -> Result<Playing, glib::BoolError> {
    gst::init().map_err(|error| glib::bool_error!("{error}"))?;
    let uri = glib::filename_to_uri(sound, None).map_err(|error| glib::bool_error!("{error}"))?;
    let playbin = gst::ElementFactory::make("playbin")
        .property("uri", uri.as_str())
        .build()?;
    // Sound only: a video track never opens a window.
    playbin.set_property_from_str("flags", "audio");
    playbin.set_property("volume", volume);
    let path = sound.to_path_buf();
    Playing::start(playbin, move |message| match message {
        gst::MessageView::Eos(_) => over(),
        gst::MessageView::Error(error) => {
            warn!(error = %error.error(), sound = %path.display(), "the sound won't play");
        }
        _ => {}
    })
}

/// Play a voice as it's made, mono at `rate`, into the output named `device`,
/// which is an echo canceller's, or the default.
fn voice(
    rate: u32,
    device: Option<&str>,
    played: Played,
    over: Box<dyn Fn()>,
) -> Result<VoicePlaying, String> {
    gst::init().map_err(|e| e.to_string())?;
    let description = match device {
        Some(_) => VOICE.to_owned(),
        None => format!("{VOICE}{HEARD}"),
    };
    let pipeline = gst::parse::launch(&description)
        .map_err(|e| e.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline")?;
    let output = match device {
        Some(device) => gst::ElementFactory::make("pulsesink")
            .property("device", device)
            .build(),
        None => gst::ElementFactory::make("autoaudiosink").build(),
    }
    .map_err(|e| e.to_string())?;
    let resample = pipeline.by_name("resample").ok_or("no audioresample")?;
    pipeline.add(&output).map_err(|e| e.to_string())?;
    resample.link(&output).map_err(|e| e.to_string())?;
    let src = pipeline
        .by_name("src")
        .and_then(|src| src.downcast::<gst_app::AppSrc>().ok())
        .ok_or("no appsrc")?;
    if device.is_none() {
        let heard = pipeline
            .by_name("heard")
            .and_then(|sink| sink.downcast::<gst_app::AppSink>().ok())
            .ok_or("no appsink")?;
        heard.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let bytes = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let samples: Vec<i16> = bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| i16::from_le_bytes(*pair))
                        .collect();
                    played(&samples);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
    }
    src.set_caps(Some(
        &gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("rate", rate as i32)
            .field("channels", 1i32)
            .field("layout", "interleaved")
            .build(),
    ));
    let playing = Playing::start(pipeline.upcast(), move |message| match message {
        gst::MessageView::Eos(_) => over(),
        gst::MessageView::Error(error) => {
            warn!(error = %error.error(), debug = ?error.debug(), "the voice failed");
            over();
        }
        _ => {}
    })
    .map_err(|e| e.to_string())?;
    Ok(VoicePlaying {
        feed: Box::new(Feed { src, rate, at: 0 }),
        playing: Box::new(playing),
    })
}

struct Feed {
    src: gst_app::AppSrc,
    rate: u32,
    /// How many samples have gone in.
    at: u64,
}

impl VoiceFeed for Feed {
    /// 20 ms a buffer: a sentence in one would reach the echo canceller all
    /// at once, as its first sample plays.
    fn push(&mut self, samples: &[f32]) -> bool {
        samples
            .chunks(self.rate as usize / 50)
            .all(|part| self.push_buffer(part))
    }

    fn end(&mut self) {
        // Refused only once it has been cut off.
        let _ = self.src.end_of_stream();
    }
}

impl Feed {
    fn push_buffer(&mut self, samples: &[f32]) -> bool {
        let start = self.at;
        self.at += samples.len() as u64;
        let time = |sample: u64| {
            gst::ClockTime::SECOND
                .mul_div_floor(sample, u64::from(self.rate))
                .unwrap_or_default()
        };
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut buffer = gst::Buffer::from_mut_slice(bytes);
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(time(start));
            buffer.set_duration(time(self.at) - time(start));
        }
        self.src.push_buffer(buffer).is_ok()
    }
}

/// Sound `name` from the freedesktop sound theme, wherever the data
/// directories have it.
fn theme_sound(name: &str) -> Option<PathBuf> {
    let dirs = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
    let found = dirs
        .flat_map(|dir| {
            ["oga", "ogg", "wav"].map(|ext| {
                dir.join("sounds/freedesktop/stereo")
                    .join(format!("{name}.{ext}"))
            })
        })
        .find(|path| path.is_file());
    if found.is_none() {
        warn!(name, "the sound theme has no such sound");
    }
    found
}
