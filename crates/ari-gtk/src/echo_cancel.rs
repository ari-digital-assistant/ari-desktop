//! PipeWire's echo canceller, where the user has set one up (its echo-cancel
//! module). Its source is the microphone with what the speakers play taken
//! out, and its sink, when it has one, is where it hears what they play: in
//! monitor mode it has none and hears the default output instead. Barge-in
//! listens through the one while Ari speaks into the other; without them Ari
//! would hear itself.
//!
//! Both are named for PulseAudio's elements, as Ari's other sound goes. The
//! devices' own PipeWire elements are ranked out of everyday use, and
//! `pipewiresink` turned Ari's voice into full-scale noise.

use std::cell::Cell;

use gstreamer as gst;
use gstreamer::prelude::*;
use gtk4::glib;

/// How the module's nodes start their link group, unless the user's config
/// names it. Their names change more often, and nothing else uses it.
const LINK_GROUP: &str = "echo-cancel-";

pub struct EchoCanceller {
    monitor: gst::DeviceMonitor,
    _watch: gst::bus::BusWatchGuard,
}

impl EchoCanceller {
    /// Watch the audio devices, telling `changed` whether there's an echo
    /// canceller, now and whenever that changes.
    pub fn watch(changed: impl Fn(bool) + 'static) -> Result<Self, glib::Error> {
        gst::init()?;
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Source"), None);
        monitor.add_filter(Some("Audio/Sink"), None);
        // The devices there already are listed once it starts; the bus only
        // brings the ones that come and go after.
        monitor
            .start()
            .map_err(|error| glib::Error::new(gst::CoreError::Failed, &error.to_string()))?;
        let initially = source(&monitor).is_some();
        changed(initially);
        let present = Cell::new(initially);
        let watched = monitor.downgrade();
        let watch = monitor
            .bus()
            .add_watch_local(move |_, message| {
                if let gst::MessageView::DeviceAdded(_) | gst::MessageView::DeviceRemoved(_) =
                    message.view()
                    && let Some(monitor) = watched.upgrade()
                {
                    let now = source(&monitor).is_some();
                    if present.replace(now) != now {
                        changed(now);
                    }
                }
                glib::ControlFlow::Continue
            })
            .map_err(|error| glib::Error::new(gst::CoreError::Failed, &error.to_string()))?;
        Ok(Self {
            monitor,
            _watch: watch,
        })
    }

    /// The name of the microphone with Ari's voice taken out.
    pub fn source(&self) -> Option<String> {
        node_name(&source(&self.monitor)?)
    }

    /// The name of where Ari's voice has to play for the echo canceller to
    /// hear it. None in monitor mode, where the default output does.
    pub fn sink(&self) -> Option<String> {
        let group = link_group(&source(&self.monitor)?)?;
        let sink = self.monitor.devices().into_iter().find(|device| {
            device.has_classes("Audio/Sink") && link_group(device).as_ref() == Some(&group)
        })?;
        node_name(&sink)
    }
}

impl Drop for EchoCanceller {
    fn drop(&mut self) {
        self.monitor.stop();
    }
}

fn source(monitor: &gst::DeviceMonitor) -> Option<gst::Device> {
    monitor.devices().into_iter().find(|device| {
        device.has_classes("Audio/Source")
            && !is_monitor(device)
            && link_group(device).is_some_and(|group| group.starts_with(LINK_GROUP))
    })
}

fn link_group(device: &gst::Device) -> Option<String> {
    device.properties()?.get::<String>("node.link-group").ok()
}

/// Its name as PulseAudio's elements take it.
fn node_name(device: &gst::Device) -> Option<String> {
    device.properties()?.get::<String>("node.name").ok()
}

/// What PulseAudio lists as a source for every sink: what it plays.
fn is_monitor(device: &gst::Device) -> bool {
    device
        .properties()
        .and_then(|properties| properties.get::<String>("device.class").ok())
        .is_some_and(|class| class == "monitor")
}
