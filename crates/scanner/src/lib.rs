//! Generates Rust bindings from a Wayland protocol XML file.
//!
//! For every interface the output contains a module with: a static
//! description, the protocol's enums, a typed handle with one method per
//! event, and a `Requests` trait with one method per request. This is the
//! server side, which a program that is only a client can go without
//! ([`generate_client`]).
//!
//! The client side goes into a `client` module next to them: per interface
//! a typed handle with one method per request and an `Event` enum.

macro_rules! line {
    ($self:ident, $($arg:tt)*) => {{
        let _ = writeln!($self.out, $($arg)*);
    }};
}

mod client;
mod generate;
mod model;
mod parse;

/// Interfaces implemented inside the `wire` crate; no server-side handle or
/// request trait is generated for them.
const BUILTIN: &[&str] = &["wl_display", "wl_registry"];

/// Generates the bindings of one self-contained protocol file.
pub fn generate(xml: &str) -> Result<String, String> {
    let protocol = parse::parse("", xml)?;
    let world = model::World {
        protocols: &[],
        current: &protocol,
        server: true,
    };
    Ok(generate::protocol(world))
}

/// Generates the bindings of several protocol files that may refer to each
/// other's interfaces. Each entry is (module, XML); the code generated for
/// it has to be included in `crate::<module>`. Returns one string per entry.
pub fn generate_all(sources: &[(&str, &str)]) -> Result<Vec<String>, String> {
    generate_sides(sources, true)
}

/// The same as [`generate_all`], but of each interface only its
/// description, its enums and the client side.
pub fn generate_client(sources: &[(&str, &str)]) -> Result<Vec<String>, String> {
    generate_sides(sources, false)
}

fn generate_sides(sources: &[(&str, &str)], server: bool) -> Result<Vec<String>, String> {
    let protocols = sources
        .iter()
        .map(|(module, xml)| parse::parse(module, xml).map_err(|err| format!("{module}: {err}")))
        .collect::<Result<Vec<_>, _>>()?;
    let generate = |current| {
        generate::protocol(model::World {
            protocols: &protocols,
            current,
            server,
        })
    };
    Ok(protocols.iter().map(generate).collect())
}
