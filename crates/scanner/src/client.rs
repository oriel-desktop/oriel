//! The client side of the generated bindings.

use std::fmt::Write;

use crate::generate::{camel, ident};
use crate::model::*;

/// Method names already taken on generated handles.
const HANDLE_METHODS: &[&str] = &["id", "version", "is_alive", "proxy"];

/// Its events are consumed inside `wire` and never reach generated code.
const DISPLAY: &str = "wl_display";

pub fn protocol(world: World<'_>, out: &mut String) {
    let mut generator = Generator { world, out };
    generator.protocol();
}

struct Generator<'a> {
    world: World<'a>,
    out: &'a mut String,
}

fn has_events(interface: &Interface) -> bool {
    interface.name != DISPLAY && !interface.events.is_empty()
}

impl Generator<'_> {
    fn doc(&mut self, indent: &str, text: &str) {
        if !text.is_empty() {
            line!(self, "{indent}/// {text}");
        }
    }

    fn protocol(&mut self) {
        let protocol = self.world.current;
        line!(
            self,
            "/// Client-side bindings: handles with one method per request, and events as enums."
        );
        line!(
            self,
            "#[allow(unused_variables, unused_mut, unused_imports, clippy::all)]"
        );
        line!(self, "pub mod client {{");
        line!(self, "    use wire as w;\n");
        for interface in &protocol.interfaces {
            self.interface(interface);
        }

        line!(
            self,
            "    /// An event of any interface of this protocol, with the object it was sent to."
        );
        line!(self, "    #[derive(Debug)]");
        line!(self, "    pub enum Event {{");
        for interface in protocol.interfaces.iter().filter(|i| has_events(i)) {
            let handle = camel(&interface.name);
            line!(
                self,
                "        {handle}({handle}, {}::Event),",
                interface.name
            );
        }
        line!(self, "    }}\n");
        line!(self, "    impl Event {{");
        line!(
            self,
            "        /// Decodes a raw event. Returns `None` for an object whose interface is not part of this protocol."
        );
        line!(
            self,
            "        pub fn decode(raw: &w::RawEvent) -> Result<Option<Self>, w::ConnectionError> {{"
        );
        // A protocol none of whose interfaces has events decodes nothing.
        if !protocol.interfaces.iter().any(has_events) {
            line!(self, "            let _ = raw;");
            line!(self, "            Ok(None)");
            line!(self, "        }}");
            line!(self, "    }}");
            line!(self, "}}");
            return;
        }
        line!(self, "            let proxy = raw.proxy();");
        line!(self, "            Ok(Some(match proxy.interface().name {{");
        for interface in protocol.interfaces.iter().filter(|i| has_events(i)) {
            line!(
                self,
                "                \"{name}\" => Self::{handle}(w::ProxyType::from_proxy(proxy.clone()), {name}::decode(raw)?),",
                name = interface.name,
                handle = camel(&interface.name)
            );
        }
        line!(self, "                _ => return Ok(None),");
        line!(self, "            }}))");
        line!(self, "        }}");
        line!(self, "    }}");
        line!(self, "}}");
    }

    /// Path of the client handle type of `target`, if it is part of this protocol.
    fn handle(&self, target: &str) -> Option<String> {
        let module = self.world.client_module(target)?;
        Some(format!("{module}::{}", camel(target)))
    }

    /// Path of the type generated for an `enum="..."` reference. Enums are
    /// shared with the server side.
    fn arg_enum(&self, interface: &Interface, arg: &Arg) -> Option<String> {
        let reference = arg.enumeration.as_deref()?;
        let (owner, name) = match reference.split_once('.') {
            Some((owner, name)) => (owner, name),
            None => (interface.name.as_str(), reference),
        };
        let owner_interface = self.world.interface(owner)?;
        owner_interface.enums.iter().find(|e| e.name == name)?;
        let module = self.world.server_module(owner, "super::super")?;
        Some(format!("{module}::{}", camel(name)))
    }

    fn interface(&mut self, interface: &Interface) {
        let handle = camel(&interface.name);
        self.doc("    ", &interface.summary);
        line!(self, "    pub mod {} {{", interface.name);
        line!(self, "        use wire as w;");
        let mut shared = vec!["INTERFACE".to_string()];
        shared.extend(interface.enums.iter().map(|e| camel(&e.name)));
        line!(
            self,
            "        pub use super::super::{}::{{{}}};\n",
            interface.name,
            shared.join(", ")
        );

        self.doc("        ", &interface.summary);
        line!(self, "        #[derive(Clone, PartialEq, Eq, Hash)]");
        line!(self, "        pub struct {handle}(w::Proxy);\n");
        line!(self, "        impl std::fmt::Debug for {handle} {{");
        line!(
            self,
            "            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{ self.0.fmt(f) }}"
        );
        line!(self, "        }}\n");
        line!(self, "        impl w::ProxyType for {handle} {{");
        line!(
            self,
            "            fn interface() -> &'static w::Interface {{ &INTERFACE }}"
        );
        line!(
            self,
            "            fn from_proxy(proxy: w::Proxy) -> Self {{ Self(proxy) }}"
        );
        line!(
            self,
            "            fn proxy(&self) -> &w::Proxy {{ &self.0 }}"
        );
        line!(self, "        }}\n");

        line!(self, "        impl {handle} {{");
        line!(
            self,
            "            pub fn id(&self) -> u32 {{ self.0.id() }}"
        );
        line!(
            self,
            "            pub fn version(&self) -> u32 {{ self.0.version() }}"
        );
        line!(
            self,
            "            pub fn is_alive(&self) -> bool {{ self.0.is_alive() }}"
        );
        for (opcode, request) in interface.requests.iter().enumerate() {
            self.request(interface, opcode, request);
        }
        line!(self, "        }}");

        if has_events(interface) {
            self.events(interface);
        }
        line!(self, "    }}");
        line!(self, "    pub use self::{}::{handle};\n", interface.name);
    }

    fn request(&mut self, interface: &Interface, opcode: usize, request: &Message) {
        let mut params = String::new();
        let mut writes = Vec::new();
        // (generic parameter, interface expression, version expression, return type)
        let mut created = None;
        for arg in &request.args {
            let name = ident(&arg.name);
            let (ty, write) = match (arg.ty, self.arg_enum(interface, arg)) {
                (ArgType::Int, Some(path)) => (path, format!("m.int({name}.raw() as i32)")),
                (ArgType::Uint, Some(path)) => (path, format!("m.uint({name}.raw())")),
                (ArgType::Int, None) => ("i32".into(), format!("m.int({name})")),
                (ArgType::Uint, None) => ("u32".into(), format!("m.uint({name})")),
                (ArgType::Fixed, _) => ("w::Fixed".into(), format!("m.fixed({name})")),
                (ArgType::Array, _) => ("&[u8]".into(), format!("m.array({name})")),
                (ArgType::Fd, _) => (
                    "std::os::fd::BorrowedFd<'_>".into(),
                    format!("m.fd({name})"),
                ),
                (ArgType::String, _) if arg.allow_null => {
                    ("Option<&str>".into(), format!("m.string({name})"))
                }
                (ArgType::String, _) => ("&str".into(), format!("m.string(Some({name}))")),
                (ArgType::Object, _) => {
                    let target = arg
                        .interface
                        .as_deref()
                        .and_then(|target| self.handle(target));
                    let (ty, id) = match &target {
                        Some(path) => (path.as_str(), "w::ProxyType::proxy(o).id()"),
                        None => ("w::Proxy", "o.id()"),
                    };
                    if arg.allow_null {
                        (
                            format!("Option<&{ty}>"),
                            format!("m.object({name}.map(|o| {id}))"),
                        )
                    } else {
                        (
                            format!("&{ty}"),
                            format!("m.object(Some({{ let o = {name}; {id} }}))"),
                        )
                    }
                }
                (ArgType::NewId, _) => {
                    assert!(
                        created.is_none(),
                        "{}.{}: more than one new_id",
                        interface.name,
                        request.name
                    );
                    created = Some(match arg.interface.as_deref() {
                        Some(target) => {
                            let path = self.handle(target).unwrap_or_else(|| {
                                panic!(
                                    "{}.{}: new_id of unknown interface {target}",
                                    interface.name, request.name
                                )
                            });
                            (
                                "",
                                format!("<{path} as w::ProxyType>::interface()"),
                                "self.0.version()",
                                path,
                            )
                        }
                        // The caller picks the interface and its version,
                        // which go on the wire in front of the id.
                        None => {
                            params.push_str(", version: u32");
                            writes.push("m.string(Some(T::interface().name));".to_string());
                            writes.push("m.uint(version);".to_string());
                            (
                                "<T: w::ProxyType>",
                                "T::interface()".to_string(),
                                "version",
                                "T".to_string(),
                            )
                        }
                    });
                    writes.push("m.new_id(created.id());".to_string());
                    continue;
                }
            };
            let _ = write!(params, ", {name}: {ty}");
            writes.push(format!("{write};"));
        }

        let method = if HANDLE_METHODS.contains(&request.name.as_str()) {
            format!("send_{}", request.name)
        } else {
            ident(&request.name)
        };
        let send = format!("self.0.send({opcode}, |m| {{ {} }});", writes.join(" "));
        self.doc("            ", &request.summary);
        match created {
            Some((generic, interface_expr, version, ty)) => {
                line!(
                    self,
                    "            pub fn {method}{generic}(&self{params}) -> {ty} {{"
                );
                line!(
                    self,
                    "                let created = self.0.create({interface_expr}, {version});"
                );
                line!(self, "                {send}");
                line!(self, "                w::ProxyType::from_proxy(created)");
            }
            None => {
                line!(self, "            pub fn {method}(&self{params}) {{");
                line!(self, "                {send}");
            }
        }
        line!(self, "            }}");
    }

    fn events(&mut self, interface: &Interface) {
        let mut arms = Vec::new();
        line!(self, "");
        line!(self, "        /// Events of `{}`.", interface.name);
        line!(self, "        #[derive(Debug)]");
        line!(self, "        pub enum Event {{");
        for (opcode, event) in interface.events.iter().enumerate() {
            let variant = camel(&event.name);
            let mut fields = Vec::new();
            let mut reads = Vec::new();
            for arg in &event.args {
                let name = ident(&arg.name);
                let (ty, read) = self.event_arg(interface, arg);
                fields.push(format!("{name}: {ty}"));
                reads.push(format!("{name}: {read}"));
            }
            self.doc("            ", &event.summary);
            if fields.is_empty() {
                line!(self, "            {variant},");
                arms.push(format!("{opcode} => Event::{variant},"));
            } else {
                line!(self, "            {variant} {{ {} }},", fields.join(", "));
                arms.push(format!(
                    "{opcode} => Event::{variant} {{ {} }},",
                    reads.join(", ")
                ));
            }
        }
        line!(self, "        }}\n");

        line!(
            self,
            "        pub fn decode(raw: &w::RawEvent) -> Result<Event, w::ConnectionError> {{"
        );
        line!(self, "            let mut r = raw.args();");
        line!(self, "            let event = match raw.opcode() {{");
        for arm in arms {
            line!(self, "                {arm}");
        }
        line!(
            self,
            "                opcode => return Err(w::ConnectionError::Malformed(format!(\"unknown event {{opcode}} on {}\"))),",
            interface.name
        );
        line!(self, "            }};");
        line!(self, "            r.finish()?;");
        line!(self, "            Ok(event)");
        line!(self, "        }}");
    }

    /// Rust type and decoding expression of an event argument.
    fn event_arg(&self, interface: &Interface, arg: &Arg) -> (String, String) {
        let simple = |ty: &str, expr: &str| (ty.to_string(), expr.to_string());
        match (arg.ty, self.arg_enum(interface, arg)) {
            (ArgType::Int | ArgType::Uint, Some(path)) => {
                let read = if arg.ty == ArgType::Int {
                    "r.int()? as u32"
                } else {
                    "r.uint()?"
                };
                let expr = format!(
                    "{{ let raw = {read}; {path}::from_raw(raw).ok_or_else(|| r.invalid_enum(\"{}\", raw))? }}",
                    arg.name
                );
                (path, expr)
            }
            (ArgType::Int, None) => simple("i32", "r.int()?"),
            (ArgType::Uint, None) => simple("u32", "r.uint()?"),
            (ArgType::Fixed, _) => simple("w::Fixed", "r.fixed()?"),
            (ArgType::Array, _) => simple("Vec<u8>", "r.array()?"),
            (ArgType::Fd, _) => simple("std::os::fd::OwnedFd", "r.fd()?"),
            (ArgType::String, _) if arg.allow_null => simple("Option<String>", "r.opt_string()?"),
            (ArgType::String, _) => simple("String", "r.string()?"),
            (ArgType::Object | ArgType::NewId, _) => {
                let target = arg
                    .interface
                    .as_deref()
                    .and_then(|target| self.handle(target));
                match (target, arg.ty, arg.allow_null) {
                    (Some(path), ArgType::NewId, _) => (path, "r.new_id()?".into()),
                    (Some(path), _, true) => (format!("Option<{path}>"), "r.opt_object()?".into()),
                    (Some(path), _, false) => (path, "r.object()?".into()),
                    (None, ArgType::NewId, _) => panic!(
                        "{}: new_id without a known interface in an event",
                        interface.name
                    ),
                    (None, _, true) => simple("Option<w::Proxy>", "r.opt_any_object()?"),
                    (None, _, false) => simple("w::Proxy", "r.any_object()?"),
                }
            }
        }
    }
}
