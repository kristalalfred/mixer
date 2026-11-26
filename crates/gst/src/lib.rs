mod desk;
mod pad;

use gst::glib;
use gst::prelude::*;

pub use desk::MixerDesk;
pub use pad::{MixerDeskPad, MixerDeskSrcPad};

fn plugin_init(plugin: &gst::Plugin) -> Result<(), glib::BoolError> {
    gst::Element::register(
        Some(plugin),
        "mixerdesk",
        gst::Rank::NONE,
        MixerDesk::static_type(),
    )
}

gst::plugin_define!(
    mixer,
    env!("CARGO_PKG_DESCRIPTION"),
    plugin_init,
    concat!(env!("CARGO_PKG_VERSION"), "-", env!("COMMIT_ID")),
    "MIT/X11",
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_REPOSITORY"),
    env!("BUILD_REL_DATE")
);
