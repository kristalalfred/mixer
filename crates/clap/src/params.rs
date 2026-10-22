use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_host::events::Pckn;
use clack_host::events::event_types::ParamValueEvent;
use clack_host::plugin::PluginMainThreadHandle;
use clack_host::utils::ClapId;
use std::ffi::CString;

pub(crate) struct Param {
    id: ClapId,
    pub(crate) name: String,
    bare_name: String,
    pub(crate) read_only: bool,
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

pub(crate) enum Missing {
    Unknown,
    Ambiguous(Vec<String>),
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
                    let bare_name = String::from_utf8_lossy(info.name).into_owned();
                    let module = String::from_utf8_lossy(info.module);
                    list.push(Param {
                        id: info.id,
                        name: if module.is_empty() {
                            bare_name.clone()
                        } else {
                            format!("{module}/{bare_name}")
                        },
                        bare_name,
                        read_only: info.flags.contains(ParamInfoFlags::IS_READONLY),
                        min: info.min_value,
                        max: info.max_value,
                    });
                }
            }
        }
        Params { extension, list }
    }

    // Claude: CLAP lets parameters in different modules share a name, so a bare name
    // has to be unique and the module-qualified one always is.
    pub(crate) fn find(&self, query: &str) -> Result<&Param, Missing> {
        let query = query.to_lowercase();
        let named = |name: fn(&Param) -> &str| -> Vec<&Param> {
            self.list
                .iter()
                .filter(|param| name(param).to_lowercase() == query)
                .collect()
        };
        let mut matches = named(|param| &param.name);
        if matches.is_empty() {
            matches = named(|param| &param.bare_name);
        }
        match matches.as_slice() {
            [] => Err(Missing::Unknown),
            [only] => Ok(only),
            several => Err(Missing::Ambiguous(
                several.iter().map(|param| param.name.clone()).collect(),
            )),
        }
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
