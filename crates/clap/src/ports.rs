use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::audio_ports_config::{
    AudioPortsConfigBuffer, AudioPortsConfiguration, MainPortInfo, PluginAudioPortsConfig,
};
use clack_host::plugin::InactivePluginMainThreadHandle;
use mixer_engine::Layout;

pub(crate) struct Offered(pub(crate) Vec<String>);

pub(crate) fn select(
    plugin: &mut InactivePluginMainThreadHandle,
    layout: Layout,
) -> Result<(), Offered> {
    let channels = layout.channels() as u32;
    if let Some(configs) = plugin.get_extension::<PluginAudioPortsConfig>() {
        let mut buffer = AudioPortsConfigBuffer::new();
        let mut offered = Vec::new();
        let mut matching = None;
        for index in 0..configs.count(plugin) {
            let Some(config) = configs.get(plugin, index, &mut buffer) else {
                continue;
            };
            if matching.is_none() && fits(&config, channels) {
                matching = Some(config.id);
            }
            offered.push(describe_config(&config));
        }
        let Some(id) = matching else {
            return Err(Offered(offered));
        };
        if configs.select(plugin, id).is_err() {
            return Err(Offered(offered));
        }
    }
    let inputs = port_channels(plugin, true);
    let outputs = port_channels(plugin, false);
    if inputs == [channels] && outputs == [channels] {
        Ok(())
    } else {
        Err(Offered(vec![describe_ports(&inputs, &outputs)]))
    }
}

fn fits(config: &AudioPortsConfiguration, channels: u32) -> bool {
    let main = |port: Option<MainPortInfo>| port.map(|port| port.channel_count);
    config.input_port_count == 1
        && config.output_port_count == 1
        && main(config.main_input) == Some(channels)
        && main(config.main_output) == Some(channels)
}

fn port_channels(plugin: &InactivePluginMainThreadHandle, input: bool) -> Vec<u32> {
    let Some(ports) = plugin.get_extension::<PluginAudioPorts>() else {
        return Vec::new();
    };
    let mut buffer = AudioPortInfoBuffer::new();
    (0..ports.count(plugin, input))
        .map(|index| {
            ports
                .get(plugin, index, input, &mut buffer)
                .map_or(0, |port| port.channel_count)
        })
        .collect()
}

fn describe_config(config: &AudioPortsConfiguration) -> String {
    let side = |ports: u32, main: Option<MainPortInfo>| match (ports, main) {
        (0, _) => "nothing".to_string(),
        (1, Some(main)) => format!("{} ch", main.channel_count),
        (_, Some(main)) => format!("{} ch and {} more ports", main.channel_count, ports - 1),
        (_, None) => format!("{ports} ports without a main port"),
    };
    format!(
        "{} in, {} out",
        side(config.input_port_count, config.main_input),
        side(config.output_port_count, config.main_output)
    )
}

fn describe_ports(inputs: &[u32], outputs: &[u32]) -> String {
    let side = |channels: &[u32]| match channels {
        [] => "nothing".to_string(),
        channels => channels
            .iter()
            .map(|count| format!("{count} ch"))
            .collect::<Vec<_>>()
            .join(" + "),
    };
    format!("{} in, {} out", side(inputs), side(outputs))
}
