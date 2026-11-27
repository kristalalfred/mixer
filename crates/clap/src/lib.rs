mod discovery;
mod error;
mod host;
mod params;
mod plugin;
mod ports;
mod processor;
mod threaded;

#[cfg(test)]
mod tests;

pub use error::{ClapError, Failure};
pub use plugin::Plugin;
pub use processor::Processor;
pub use threaded::ThreadedPlugin;
