use crate::{BoxError, Desk, InsertControl, Result};
use mixer_clap::{ClapError, Plugin};

impl InsertControl for Plugin {
    fn label(&self) -> &str {
        self.name()
    }

    fn set(&mut self, param: &str, value: &str) -> std::result::Result<(), BoxError> {
        Ok(Plugin::set(self, param, value)?)
    }

    fn poll(&mut self) {
        Plugin::poll(self);
    }

    fn failure(&self) -> Option<String> {
        Plugin::failure(self).map(|failure| failure.to_string())
    }
}

impl Desk {
    pub fn add_plugin(&mut self, channel: &str, name: &str, query: &str) -> Result<()> {
        self.add_insert(channel, name, |spec| {
            let mut plugin = Plugin::open(query)?;
            let processor = plugin.activate(spec)?;
            Ok::<_, ClapError>((plugin, processor))
        })
    }
}
