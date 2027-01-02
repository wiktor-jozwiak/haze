//! ASIO (Windows, feature `asio`). A device id is `asio:<driver name>`. ASIO runs one driver at a
//! time and that driver carries both directions, so the two pickers are kept on the same one.

use crate::engine::Config;

pub const PREFIX: &str = "asio:";

/// Whether this build can open ASIO drivers.
pub const AVAILABLE: bool = cfg!(all(windows, feature = "asio"));

pub fn is_asio(id: Option<&str>) -> bool {
    id.is_some_and(|i| i.starts_with(PREFIX))
}

/// The driver a config asks for; the input's wins.
pub fn driver(cfg: &Config) -> Option<&str> {
    [&cfg.input, &cfg.output]
        .into_iter()
        .find_map(|d| d.as_deref()?.strip_prefix(PREFIX))
}

/// Call after the user picked a device: brings the other side in line with it.
pub fn pair(cfg: &mut Config, picked_input: bool) {
    let (picked, other) = if picked_input {
        (&cfg.input, &mut cfg.output)
    } else {
        (&cfg.output, &mut cfg.input)
    };
    if is_asio(picked.as_deref()) {
        // no input stays no input (DI player)
        if picked_input || other.is_some() {
            other.clone_from(picked);
        }
    } else if is_asio(other.as_deref()) && (picked.is_some() || !picked_input) {
        *other = None;
    }
}

/// The same config without ASIO: for a build without it, or a driver that will not open.
pub fn without(cfg: &Config) -> Config {
    let mut c = cfg.clone();
    c.input = c.input.filter(|i| !is_asio(Some(i)));
    c.output = c.output.filter(|o| !is_asio(Some(o)));
    c
}

/// Installed drivers, by name. Reads the registry only: nothing is loaded.
#[cfg(all(windows, feature = "asio"))]
pub(crate) fn driver_names() -> Vec<String> {
    asio_sys::Asio::new().driver_names()
}

/// The driver as a cpal device, and the buffer to ask it for. Clone the device for the second
/// direction: both streams must come from one.
#[cfg(all(windows, feature = "asio"))]
pub(crate) fn open(name: &str, buffer: u32) -> Result<(cpal::Host, cpal::Device, u32), String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::host_from_id(cpal::HostId::Asio).map_err(|e| e.to_string())?;
    let dev = host
        .devices()
        .map_err(|e| e.to_string())?
        .find(|d| d.name().is_ok_and(|n| n == name))
        .ok_or(format!("ASIO driver {name} did not open"))?;
    let sup = dev.default_output_config().map_err(|e| e.to_string())?;
    let buffer = match *sup.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => buffer.clamp(min, max.max(min)),
        cpal::SupportedBufferSize::Unknown => buffer,
    };
    Ok((host, dev, buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(input: Option<&str>, output: Option<&str>) -> Config {
        Config {
            input: input.map(Into::into),
            output: output.map(Into::into),
            ..Config::default()
        }
    }

    fn picked(mut c: Config, input: bool) -> (Option<String>, Option<String>) {
        pair(&mut c, input);
        (c.input, c.output)
    }

    fn both(i: Option<&str>, o: Option<&str>) -> (Option<String>, Option<String>) {
        (i.map(Into::into), o.map(Into::into))
    }

    #[test]
    fn asio_takes_both_sides() {
        let a = Some("asio:X");
        assert_eq!(picked(cfg(a, Some("Speakers")), true), both(a, a));
        assert_eq!(picked(cfg(Some("Mic"), a), false), both(a, a));
        assert_eq!(picked(cfg(None, a), false), both(None, a));
    }

    #[test]
    fn leaving_asio_drops_the_other_side() {
        let a = Some("asio:X");
        assert_eq!(picked(cfg(Some("Line"), a), true), both(Some("Line"), None));
        assert_eq!(
            picked(cfg(a, Some("Speakers")), false),
            both(None, Some("Speakers"))
        );
        assert_eq!(picked(cfg(a, None), false), both(None, None));
        assert_eq!(picked(cfg(None, a), true), both(None, a));
    }

    #[test]
    fn without_asio() {
        let c = without(&cfg(Some("asio:X"), Some("asio:X")));
        assert_eq!((c.input, c.output), both(None, None));
        assert_eq!(driver(&cfg(Some("Line"), Some("asio:Y"))), Some("Y"));
    }
}
