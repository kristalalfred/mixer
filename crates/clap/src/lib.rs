mod discovery;
mod error;
mod host;
mod params;
mod plugin;
mod ports;
mod processor;

#[cfg(test)]
mod tests;

pub use error::{ClapError, Failure};
pub use plugin::Plugin;
pub use processor::Processor;
