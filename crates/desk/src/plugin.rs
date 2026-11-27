use crate::{BoxError, Desk, InsertControl, Result};
use mixer_clap::{ClapError, ThreadedPlugin};

impl InsertControl for ThreadedPlugin {
    fn label(&self) -> &str {
        self.name()
    }

    fn set(&mut self, param: &str, value: &str) -> std::result::Result<(), BoxError> {
        Ok(ThreadedPlugin::set(self, param, value)?)
    }

    fn failure(&self) -> Option<String> {
        ThreadedPlugin::failure(self).map(|failure| failure.to_string())
    }
}

impl Desk {
    pub fn add_plugin(&mut self, channel: &str, name: &str, query: &str) -> Result<()> {
        self.add_insert(channel, name, |spec| {
            let mut plugin = ThreadedPlugin::open(query)?;
            let processor = plugin.activate(spec)?;
            Ok::<_, ClapError>((plugin, processor))
        })
    }
}
