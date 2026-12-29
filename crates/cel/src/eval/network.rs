//! IP address and CIDR network builtins: parsing, formatting, classification,
//! and containment checks for the `net` extension.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::{Cidr, ErrorSet, Result, Value};

use super::memory::brief;
use super::no_overload;

pub(crate) fn eval_ip_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Ip(value) => Ok(Value::Ip(value)),
        Value::String(value) => parse_ip_value(&value),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to net.IP",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_cidr_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Cidr(value) => Ok(Value::Cidr(value)),
        Value::String(value) => parse_cidr_value(&value),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to net.CIDR",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_ip_is_canonical(value: Value) -> Result<Value> {
    let Value::String(input) = value else {
        return Err(no_overload("ip.isCanonical expects a string"));
    };
    let parsed = parse_ip_addr_for_cel(&input)?;
    Ok(Value::Bool(input.as_ref() == format_ip(parsed)))
}

fn parse_ip_value(input: &str) -> Result<Value> {
    parse_ip_addr_for_cel(input).map(Value::Ip)
}

fn parse_cidr_value(input: &str) -> Result<Value> {
    parse_cidr_for_cel(input).map(Value::Cidr)
}

pub(crate) fn validate_network_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match name {
        "family"
        | "isUnspecified"
        | "isLoopback"
        | "isGlobalUnicast"
        | "isLinkLocalMulticast"
        | "isLinkLocalUnicast"
        | "ip"
        | "masked"
        | "prefixLength" => match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        },
        "containsIP" => match args {
            [Value::Ip(_) | Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "containsIP argument must be net.IP or string, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload("containsIP expects exactly one argument")),
        },
        "containsCIDR" => match args {
            [Value::Cidr(_) | Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "containsCIDR argument must be net.CIDR or string, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload("containsCIDR expects exactly one argument")),
        },
        _ => Err(no_overload(format!(
            "unbound network receiver method in validation: {name}"
        ))),
    }
}

pub(crate) fn eval_network_receiver_method(
    target: Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    validate_network_receiver_args(name, args)?;
    match (target, name) {
        (Value::Ip(ip), "family") => Ok(Value::Int(ip_family(ip))),
        (Value::Ip(ip), "isUnspecified") => Ok(Value::Bool(ip_is_unspecified(ip))),
        (Value::Ip(ip), "isLoopback") => Ok(Value::Bool(ip_is_loopback(ip))),
        (Value::Ip(ip), "isGlobalUnicast") => Ok(Value::Bool(ip_is_global_unicast(ip))),
        (Value::Ip(ip), "isLinkLocalMulticast") => Ok(Value::Bool(ip_is_link_local_multicast(ip))),
        (Value::Ip(ip), "isLinkLocalUnicast") => Ok(Value::Bool(ip_is_link_local_unicast(ip))),
        (Value::Cidr(cidr), "containsIP") => {
            let ip = network_ip_arg(&args[0])?;
            Ok(Value::Bool(cidr_contains_ip(&cidr, ip)))
        }
        (Value::Cidr(cidr), "containsCIDR") => {
            let other = network_cidr_arg(&args[0])?;
            Ok(Value::Bool(cidr_contains_cidr(&cidr, &other)))
        }
        (Value::Cidr(cidr), "ip") => Ok(Value::Ip(cidr.ip())),
        (Value::Cidr(cidr), "masked") => Ok(Value::Cidr(mask_cidr(&cidr))),
        (Value::Cidr(cidr), "prefixLength") => Ok(Value::Int(i64::from(cidr.prefix_len()))),
        (target, name) => Err(no_overload(format!(
            "{name} receiver is not supported on {target:?}",
            target = brief(&target)
        ))),
    }
}

fn network_ip_arg(value: &Value) -> Result<IpAddr> {
    match value {
        Value::Ip(value) => Ok(*value),
        Value::String(value) => parse_ip_addr_for_cel(value),
        other => Err(no_overload(format!(
            "containsIP argument must be net.IP or string, got {other:?}",
            other = brief(&other)
        ))),
    }
}

fn network_cidr_arg(value: &Value) -> Result<Cidr> {
    match value {
        Value::Cidr(value) => Ok(value.clone()),
        Value::String(value) => parse_cidr_for_cel(value),
        other => Err(no_overload(format!(
            "containsCIDR argument must be net.CIDR or string, got {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn parse_ip_addr_for_cel(input: &str) -> Result<IpAddr> {
    // CEL's network extension accepts canonical Rust/Go-style IP strings, but
    // the conformance corpus rejects scoped-zone input and dotted IPv4-mapped
    // IPv6 spellings while still treating hex IPv4-mapped IPv6 as equal to
    // the corresponding IPv4 address.
    if input.contains('%') {
        return Err(ErrorSet::eval("IP Address with zone value is not allowed"));
    }
    let parsed = input.parse::<IpAddr>().map_err(|_| ip_parse_error(input))?;
    if is_dotted_ipv4_mapped_ipv6(input, parsed) {
        return Err(ErrorSet::eval("IPv4-mapped IPv6 address is not allowed"));
    }
    Ok(canonical_ip(parsed))
}

fn parse_cidr_for_cel(input: &str) -> Result<Cidr> {
    // CIDR parsing keeps the address bits as written so `.ip()` can expose the
    // address component and `.masked()` can explicitly normalize host bits.
    if input.contains('%') {
        return Err(ErrorSet::eval("CIDR with zone value is not allowed"));
    }
    let Some((ip, prefix)) = input.split_once('/') else {
        return Err(cidr_parse_error());
    };
    if prefix.is_empty() || prefix.contains('/') {
        return Err(cidr_parse_error());
    }
    let parsed = ip.parse::<IpAddr>().map_err(|_| cidr_parse_error())?;
    if is_dotted_ipv4_mapped_ipv6(ip, parsed) {
        return Err(ErrorSet::eval("IPv4-mapped IPv6 address is not allowed"));
    }
    let parsed = canonical_ip(parsed);
    let prefix_len = prefix.parse::<u8>().map_err(|_| cidr_parse_error())?;
    let max_prefix = match parsed {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    if prefix_len > max_prefix {
        return Err(cidr_parse_error());
    }
    Ok(Cidr::new(parsed, prefix_len))
}

fn ip_parse_error(input: &str) -> ErrorSet {
    let suffix = if input.contains(':') {
        "parse error"
    } else {
        "parse error during conversion from string"
    };
    ErrorSet::eval(format!("IP Address '{input}' {suffix}"))
}

fn cidr_parse_error() -> ErrorSet {
    ErrorSet::eval("network address parse error during conversion from string")
}

fn is_dotted_ipv4_mapped_ipv6(input: &str, parsed: IpAddr) -> bool {
    input.contains('.') && matches!(parsed, IpAddr::V6(value) if ipv4_mapped(value).is_some())
}

fn canonical_ip(value: IpAddr) -> IpAddr {
    match value {
        IpAddr::V6(value) => ipv4_mapped(value)
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(value)),
        value => value,
    }
}

fn ipv4_mapped(value: Ipv6Addr) -> Option<Ipv4Addr> {
    let octets = value.octets();
    (octets[..10] == [0; 10] && octets[10] == 0xff && octets[11] == 0xff)
        .then(|| Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]))
}

pub(crate) fn format_ip(value: IpAddr) -> String {
    canonical_ip(value).to_string()
}

pub(crate) fn format_cidr(value: &Cidr) -> String {
    format!("{}/{}", format_ip(value.ip()), value.prefix_len())
}

fn ip_family(value: IpAddr) -> i64 {
    match value {
        IpAddr::V4(_) => 4,
        IpAddr::V6(_) => 6,
    }
}

fn ip_is_unspecified(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => value.octets() == [0, 0, 0, 0],
        IpAddr::V6(value) => value.octets() == [0; 16],
    }
}

fn ip_is_loopback(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => value.octets()[0] == 127,
        IpAddr::V6(value) => {
            value.octets() == {
                let mut loopback = [0; 16];
                loopback[15] = 1;
                loopback
            }
        }
    }
}

fn ip_is_global_unicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets != [0, 0, 0, 0]
                && octets != [255, 255, 255, 255]
                && !(224..=239).contains(&octets[0])
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets != [0; 16] && octets[0] != 0xff
        }
    }
}

fn ip_is_link_local_multicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets[0] == 224 && octets[1] == 0 && octets[2] == 0
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets[0] == 0xff && octets[1] == 0x02
        }
    }
}

fn ip_is_link_local_unicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets[0] == 169 && octets[1] == 254
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets[0] == 0xfe && (octets[1] & 0xc0) == 0x80
        }
    }
}

fn cidr_contains_ip(cidr: &Cidr, ip: IpAddr) -> bool {
    // Containment is computed against the masked network portion, even when
    // the CIDR value was constructed from an address with host bits set.
    match (canonical_ip(cidr.ip()), canonical_ip(ip)) {
        (IpAddr::V4(network), IpAddr::V4(ip)) if cidr.prefix_len() <= 32 => {
            masked_ipv4(network, cidr.prefix_len()) == masked_ipv4(ip, cidr.prefix_len())
        }
        (IpAddr::V6(network), IpAddr::V6(ip)) if cidr.prefix_len() <= 128 => {
            masked_ipv6(network, cidr.prefix_len()) == masked_ipv6(ip, cidr.prefix_len())
        }
        _ => false,
    }
}

fn cidr_contains_cidr(left: &Cidr, right: &Cidr) -> bool {
    match (canonical_ip(left.ip()), canonical_ip(right.ip())) {
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => {
            left.prefix_len() <= right.prefix_len() && cidr_contains_ip(left, right.ip())
        }
        _ => false,
    }
}

fn mask_cidr(value: &Cidr) -> Cidr {
    let ip = match canonical_ip(value.ip()) {
        IpAddr::V4(value_ip) if value.prefix_len() <= 32 => {
            IpAddr::V4(masked_ipv4(value_ip, value.prefix_len()))
        }
        IpAddr::V6(value_ip) if value.prefix_len() <= 128 => {
            IpAddr::V6(masked_ipv6(value_ip, value.prefix_len()))
        }
        value_ip => value_ip,
    };
    Cidr::new(ip, value.prefix_len())
}

fn masked_ipv4(value: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    let bits = u32::from_be_bytes(value.octets());
    let mask = if prefix_len == 0 {
        0
    } else {
        u32::MAX << (32 - prefix_len)
    };
    Ipv4Addr::from(bits & mask)
}

fn masked_ipv6(value: Ipv6Addr, prefix_len: u8) -> Ipv6Addr {
    let bits = u128::from_be_bytes(value.octets());
    let mask = if prefix_len == 0 {
        0
    } else {
        u128::MAX << (128 - prefix_len)
    };
    Ipv6Addr::from(bits & mask)
}
