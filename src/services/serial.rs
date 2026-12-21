use super::ServiceError;
use super::catalog::{
    SERIAL_PARAM_BAUD_RATE, SERIAL_PARAM_DATA_BITS, SERIAL_PARAM_FLOW_CONTROL, SERIAL_PARAM_PARITY,
    SERIAL_PARAM_STOP_BITS,
};
use hodeco_contract::domain::{ParamError, ParamValues, param_str, param_u64};
use serde_json::json;
use std::future::Future;
use std::io;
use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_serial::{DataBits, FlowControl, Parity, SerialPortBuilderExt, StopBits};

const DEFAULT_BAUD_RATE: u32 = 115_200;

pub trait AsyncReadWrite: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T> AsyncReadWrite for T where T: AsyncRead + AsyncWrite + Send + Unpin {}

pub type Port = Box<dyn AsyncReadWrite>;

#[derive(Debug, Clone, PartialEq)]
pub struct SerialSettings {
    pub baud_rate: u32,
    pub data_bits: DataBits,
    pub parity: Parity,
    pub stop_bits: StopBits,
    pub flow_control: FlowControl,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            baud_rate: DEFAULT_BAUD_RATE,
            data_bits: DataBits::Eight,
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
        }
    }
}

impl SerialSettings {
    pub fn from_params(params: &ParamValues) -> Result<Self, ServiceError> {
        let baud_rate = u32::try_from(
            param_u64(params, SERIAL_PARAM_BAUD_RATE).unwrap_or(u64::from(DEFAULT_BAUD_RATE)),
        )
        .map_err(|_| {
            invalid_param(
                SERIAL_PARAM_BAUD_RATE,
                params
                    .get(SERIAL_PARAM_BAUD_RATE)
                    .cloned()
                    .unwrap_or_default(),
            )
        })?;

        let data_bits = match param_str(params, SERIAL_PARAM_DATA_BITS).unwrap_or("8") {
            "5" => DataBits::Five,
            "6" => DataBits::Six,
            "7" => DataBits::Seven,
            "8" => DataBits::Eight,
            value => return Err(invalid_param(SERIAL_PARAM_DATA_BITS, json!(value))),
        };

        let parity = match param_str(params, SERIAL_PARAM_PARITY).unwrap_or("none") {
            "none" => Parity::None,
            "odd" => Parity::Odd,
            "even" => Parity::Even,
            value => return Err(invalid_param(SERIAL_PARAM_PARITY, json!(value))),
        };

        let stop_bits = match param_str(params, SERIAL_PARAM_STOP_BITS).unwrap_or("1") {
            "1" => StopBits::One,
            "2" => StopBits::Two,
            value => return Err(invalid_param(SERIAL_PARAM_STOP_BITS, json!(value))),
        };

        let flow_control = match param_str(params, SERIAL_PARAM_FLOW_CONTROL).unwrap_or("none") {
            "none" => FlowControl::None,
            "software" => FlowControl::Software,
            "hardware" => FlowControl::Hardware,
            value => return Err(invalid_param(SERIAL_PARAM_FLOW_CONTROL, json!(value))),
        };

        Ok(Self {
            baud_rate,
            data_bits,
            parity,
            stop_bits,
            flow_control,
        })
    }
}

fn invalid_param(name: &str, value: serde_json::Value) -> ServiceError {
    ServiceError::InvalidParams(ParamError::Invalid {
        name: name.to_string(),
        value,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDescriptor {
    pub name: String,
    pub product: Option<String>,
}

fn available_ports() -> io::Result<Vec<PortDescriptor>> {
    let ports = tokio_serial::available_ports().map_err(io::Error::other)?;
    Ok(ports
        .into_iter()
        .map(|port| {
            let product = match port.port_type {
                tokio_serial::SerialPortType::UsbPort(info) => info.product,
                _ => None,
            };
            PortDescriptor {
                name: port.port_name,
                product,
            }
        })
        .collect())
}

pub trait PortEnumerator: Send + Sync {
    fn ports(&self) -> io::Result<Vec<PortDescriptor>>;
}

pub struct SystemPortEnumerator;

impl PortEnumerator for SystemPortEnumerator {
    fn ports(&self) -> io::Result<Vec<PortDescriptor>> {
        available_ports()
    }
}

pub trait PortOpener: Send + Sync {
    fn open(
        &self,
        entry: String,
        settings: SerialSettings,
    ) -> Pin<Box<dyn Future<Output = io::Result<Port>> + Send + 'static>>;

    /// Whether a Z-Wave service should probe the controller version/series
    /// immediately after opening the port. Test transports opt out so scripted
    /// frame exchanges start directly with the first user-visible frame.
    fn probe_on_connect(&self) -> bool {
        true
    }
}

pub struct SystemPortOpener;

impl PortOpener for SystemPortOpener {
    fn open(
        &self,
        entry: String,
        settings: SerialSettings,
    ) -> Pin<Box<dyn Future<Output = io::Result<Port>> + Send + 'static>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                open_serial(&entry, &settings).map(|stream| Box::new(stream) as Port)
            })
            .await
            .map_err(io::Error::other)?
        })
    }
}

pub fn open_serial(
    entry: &str,
    settings: &SerialSettings,
) -> io::Result<tokio_serial::SerialStream> {
    let builder = tokio_serial::new(entry, settings.baud_rate)
        .data_bits(settings.data_bits)
        .parity(settings.parity)
        .stop_bits(settings.stop_bits)
        .flow_control(settings.flow_control);

    builder.open_native_async().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_settings() {
        let settings = SerialSettings::from_params(&ParamValues::new()).unwrap();
        assert_eq!(settings.baud_rate, DEFAULT_BAUD_RATE);
        assert_eq!(settings.data_bits, DataBits::Eight);
        assert_eq!(settings.parity, Parity::None);
        assert_eq!(settings.stop_bits, StopBits::One);
        assert_eq!(settings.flow_control, FlowControl::None);
    }

    #[test]
    fn parses_custom_settings() {
        let params = ParamValues::from([
            ("baudRate".to_string(), json!(57_600)),
            ("dataBits".to_string(), json!("7")),
            ("parity".to_string(), json!("even")),
            ("stopBits".to_string(), json!("2")),
            ("flowControl".to_string(), json!("software")),
        ]);
        let settings = SerialSettings::from_params(&params).unwrap();
        assert_eq!(settings.baud_rate, 57_600);
        assert_eq!(settings.data_bits, DataBits::Seven);
        assert_eq!(settings.parity, Parity::Even);
        assert_eq!(settings.stop_bits, StopBits::Two);
        assert_eq!(settings.flow_control, FlowControl::Software);
    }

    #[test]
    fn rejects_invalid_settings() {
        let params = ParamValues::from([("dataBits".to_string(), json!("9"))]);
        assert!(SerialSettings::from_params(&params).is_err());

        let params = ParamValues::from([("flowControl".to_string(), json!("magic"))]);
        assert!(SerialSettings::from_params(&params).is_err());
    }
}
