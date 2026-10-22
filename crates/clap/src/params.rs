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
    module: String,
    pub(crate) read_only: bool,
    min: f64,
    max: f64,
}

impl Param {
    fn path(&self) -> String {
        format!("{}/{}", self.module, self.bare_name)
    }

    fn is_called(&self, bare_name: &str) -> bool {
        self.bare_name.to_lowercase() == bare_name.to_lowercase()
    }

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
                    let module = String::from_utf8_lossy(info.module).into_owned();
                    list.push(Param {
                        id: info.id,
                        name: if module.is_empty() {
                            bare_name.clone()
                        } else {
                            format!("{module}/{bare_name}")
                        },
                        bare_name,
                        module,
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
    // has to be unique, and a module path, "/Name" for the top level, always is.
    pub(crate) fn find(&self, query: &str) -> Result<&Param, Missing> {
        let lowered = query.to_lowercase();
        let matches: Vec<&Param> = if query.contains('/') {
            self.list
                .iter()
                .filter(|param| {
                    param.path().to_lowercase() == lowered || param.name.to_lowercase() == lowered
                })
                .collect()
        } else {
            self.list
                .iter()
                .filter(|param| param.is_called(query))
                .collect()
        };
        match matches.as_slice() {
            [] => Err(Missing::Unknown),
            [only] => Ok(only),
            several => Err(Missing::Ambiguous(
                several.iter().map(|param| self.spelling(param)).collect(),
            )),
        }
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.list.iter().map(|param| self.spelling(param)).collect()
    }

    fn spelling(&self, param: &Param) -> String {
        let namesakes = self
            .list
            .iter()
            .filter(|other| other.is_called(&param.bare_name))
            .count();
        if namesakes > 1 {
            param.path()
        } else {
            param.bare_name.clone()
        }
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
