use std::fmt::Write;
use std::sync::OnceLock;
use std::time::Instant;

use crate::Fixed;
use crate::client::ClientId;
use crate::desc::{ArgKind, Interface, MessageDesc};

/// Wire logging follows libwayland: `WAYLAND_DEBUG=1` enables it for both
/// sides, `=server` and `=client` for one of them.
pub(crate) fn enabled_by_env(side: &str) -> bool {
    std::env::var("WAYLAND_DEBUG").is_ok_and(|v| v.contains('1') || v.contains(side))
}

/// Logs one message. `client` is set on the server side, where several
/// connections share the log. `lookup` names the interface of an object id.
pub(crate) fn message(
    client: Option<ClientId>,
    outgoing: bool,
    interface: &Interface,
    id: u32,
    desc: &MessageDesc,
    body: &[u8],
    lookup: &dyn Fn(u32) -> Option<&'static str>,
) {
    static START: OnceLock<Instant> = OnceLock::new();
    let micros = START.get_or_init(Instant::now).elapsed().as_micros();
    let client = client.map(|client| format!("{{client {}}} ", client.0));
    eprintln!(
        "[{:7}.{:03}] {}{}{}#{}.{}({})",
        micros / 1000,
        micros % 1000,
        client.unwrap_or_default(),
        if outgoing { " -> " } else { "" },
        interface.name,
        id,
        desc.name,
        format_args(desc.signature, body, lookup),
    );
}

fn format_args(
    signature: &[ArgKind],
    body: &[u8],
    lookup: &dyn Fn(u32) -> Option<&'static str>,
) -> String {
    let mut out = String::new();
    let mut pos = 0;
    let word = |pos: &mut usize| -> Option<u32> {
        let bytes = body.get(*pos..*pos + 4)?;
        *pos += 4;
        Some(u32::from_ne_bytes(bytes.try_into().unwrap()))
    };
    for (i, kind) in signature.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = match kind {
            ArgKind::Fd => write!(out, "fd"),
            _ => {
                let Some(value) = word(&mut pos) else {
                    out.push_str("<truncated>");
                    break;
                };
                match kind {
                    ArgKind::Int => write!(out, "{}", value as i32),
                    ArgKind::Uint => write!(out, "{value}"),
                    ArgKind::Fixed => write!(out, "{:?}", Fixed::from_raw(value as i32)),
                    ArgKind::Object if value == 0 => write!(out, "nil"),
                    ArgKind::Object => {
                        write!(out, "{}#{value}", lookup(value).unwrap_or("[unknown]"))
                    }
                    ArgKind::NewId(interface) => {
                        let name = interface.map_or("[unknown]", |interface| interface.name);
                        write!(out, "new id {name}#{value}")
                    }
                    ArgKind::String | ArgKind::Array => {
                        let len = value as usize;
                        let bytes = body.get(pos..pos + len).unwrap_or(&[]);
                        pos += len.next_multiple_of(4);
                        if matches!(kind, ArgKind::Array) {
                            write!(out, "array[{len}]")
                        } else if len == 0 {
                            write!(out, "nil")
                        } else {
                            let text = &bytes[..bytes.len().saturating_sub(1)];
                            write!(out, "{:?}", String::from_utf8_lossy(text))
                        }
                    }
                    ArgKind::Fd => unreachable!(),
                }
            }
        };
    }
    out
}
