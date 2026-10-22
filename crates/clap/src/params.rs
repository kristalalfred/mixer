use clack_extensions::params::{ParamInfoBuffer, PluginParams};
use clack_host::events::Pckn;
use clack_host::events::event_types::ParamValueEvent;
use clack_host::plugin::PluginMainThreadHandle;
use clack_host::utils::ClapId;
use std::ffi::CString;

pub(crate) struct Param {
    id: ClapId,
    pub(crate) name: String,
    min: f64,
    max: f64,
}

impl Param {
    pub(crate) fn change(&self, value: f64) -> Result<Change, Range> {
        if (self.min..=self.max).contains(&value) {
            Ok(Change { id: self.id, value })
        } else {
            Err(Range {
                min: self.min,
                max: self.max,
            })
        }
    }
}

pub(crate) struct Range {
    pub(crate) min: f64,
    pub(crate) max: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct Change {
    id: ClapId,
    value: f64,
}

impl Change {
    pub(crate) fn event(self) -> ParamValueEvent {
        ParamValueEvent::new(0, self.id, Pckn::match_all(), self.value)
    }
}

pub(crate) struct Params {
    extension: Option<PluginParams>,
    list: Vec<Param>,
}

impl Params {
    pub(crate) fn read(plugin: &PluginMainThreadHandle) -> Params {
        let extension = plugin.get_extension::<PluginParams>();
        let mut list = Vec::new();
        if let Some(params) = extension {
            let mut buffer = ParamInfoBuffer::new();
            for index in 0..params.count(plugin) {
                if let Some(info) = params.get_info(plugin, index, &mut buffer) {
                    list.push(Param {
                        id: info.id,
                        name: String::from_utf8_lossy(info.name).into_owned(),
                        min: info.min_value,
                        max: info.max_value,
                    });
                }
            }
        }
        Params { extension, list }
    }

    pub(crate) fn find(&self, name: &str) -> Option<&Param> {
        let name = name.to_lowercase();
        self.list
            .iter()
            .find(|param| param.name.to_lowercase() == name)
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.list.iter().map(|param| param.name.clone()).collect()
    }

    pub(crate) fn text_to_value(
        &self,
        plugin: &PluginMainThreadHandle,
        param: &Param,
        text: &str,
    ) -> Option<f64> {
        let text = CString::new(text).ok()?;
        self.extension?.text_to_value(plugin, param.id, &text)
    }
}
