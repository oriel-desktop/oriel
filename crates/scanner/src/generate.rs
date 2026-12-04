use std::collections::HashSet;
use std::fmt::Write;

use crate::model::*;
use crate::{BUILTIN, client};

/// Method names already taken on generated handles.
const HANDLE_METHODS: &[&str] = &["id", "version", "client", "is_alive", "error", "object"];

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let",
    "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return",
    "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use",
    "virtual", "where", "while", "yield",
];

pub fn protocol(world: World<'_>) -> String {
    let mut out = String::new();
    for interface in &world.current.interfaces {
        Generator {
            world,
            interface,
            out: &mut out,
        }
        .interface();
    }
    client::protocol(world, &mut out);
    out
}

pub(crate) fn camel(name: &str) -> String {
    let mut out = String::new();
    for part in name.split('_').filter(|part| !part.is_empty()) {
        let mut chars = part.chars();
        out.extend(chars.next().map(|first| first.to_ascii_uppercase()));
        out.push_str(chars.as_str());
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

pub(crate) fn screaming(name: &str) -> String {
    let mut out = name.to_ascii_uppercase();
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

pub(crate) fn ident(name: &str) -> String {
    match name {
        "self" | "Self" | "super" | "crate" => format!("{name}_"),
        _ if KEYWORDS.contains(&name) => format!("r#{name}"),
        _ => name.to_string(),
    }
}

/// The wire signature of a message, as the elements of an `ArgKind` slice.
fn signature(world: World<'_>, interface: &Interface, message: &Message) -> String {
    let mut kinds = Vec::new();
    for arg in &message.args {
        let kind = match (arg.ty, &arg.interface) {
            (ArgType::Int, _) => "Int".to_string(),
            (ArgType::Uint, _) => "Uint".to_string(),
            (ArgType::Fixed, _) => "Fixed".to_string(),
            (ArgType::String, _) => "String".to_string(),
            (ArgType::Object, _) => "Object".to_string(),
            (ArgType::Array, _) => "Array".to_string(),
            (ArgType::Fd, _) => "Fd".to_string(),
            (ArgType::NewId, Some(target)) => {
                let module = world.server_module(target, "super").unwrap_or_else(|| {
                    panic!(
                        "{}.{}: new_id of unknown interface {target}",
                        interface.name, message.name
                    )
                });
                format!("NewId(Some(&{module}::INTERFACE))")
            }
            (ArgType::NewId, None) => {
                // Only wl_registry.bind: the interface and version of the new
                // object travel in front of its id.
                assert!(
                    BUILTIN.contains(&interface.name.as_str()),
                    "{}.{}: new_id without an interface",
                    interface.name,
                    message.name
                );
                kinds.extend(["w::ArgKind::String".to_string(), "w::ArgKind::Uint".into()]);
                "NewId(None)".to_string()
            }
        };
        kinds.push(format!("w::ArgKind::{kind}"));
    }
    kinds.join(", ")
}

/// Enums with repeated values cannot be Rust enums; like bitfields they
/// become a newtype with associated constants.
fn is_newtype(enumeration: &Enum) -> bool {
    let mut seen = HashSet::new();
    enumeration.bitfield
        || !enumeration
            .entries
            .iter()
            .all(|entry| seen.insert(entry.value))
}

struct Generator<'a> {
    world: World<'a>,
    interface: &'a Interface,
    out: &'a mut String,
}

impl Generator<'_> {
    fn doc(&mut self, indent: &str, text: &str) {
        if !text.is_empty() {
            line!(self, "{indent}/// {text}");
        }
    }

    /// Path of the handle type of `target`, if code is generated for it.
    fn handle(&self, target: &str) -> Option<String> {
        if BUILTIN.contains(&target) {
            None
        } else if target == self.interface.name {
            Some(camel(target))
        } else {
            let module = self.world.server_module(target, "super")?;
            Some(format!("{module}::{}", camel(target)))
        }
    }

    /// Path of the type generated for an `enum="..."` reference.
    fn enum_path(&self, reference: &str) -> Option<String> {
        let (interface, name) = match reference.split_once('.') {
            Some((interface, name)) => (interface, name),
            None => (self.interface.name.as_str(), reference),
        };
        let owner = self.world.interface(interface)?;
        owner.enums.iter().find(|e| e.name == name)?;
        if interface == self.interface.name {
            Some(camel(name))
        } else {
            let module = self.world.server_module(interface, "super")?;
            Some(format!("{module}::{}", camel(name)))
        }
    }

    fn arg_enum(&self, arg: &Arg) -> Option<String> {
        self.enum_path(arg.enumeration.as_deref()?)
    }

    fn interface(&mut self) {
        let interface = self.interface;
        let handle = camel(&interface.name);
        self.doc("", &interface.summary);
        line!(self, "#[allow(unused_variables, clippy::all)]");
        line!(self, "pub mod {} {{", interface.name);
        line!(self, "    use wire as w;\n");

        line!(
            self,
            "    pub static INTERFACE: w::Interface = w::Interface {{"
        );
        line!(self, "        name: \"{}\",", interface.name);
        line!(self, "        version: {},", interface.version);
        for (field, messages) in [
            ("requests", &interface.requests),
            ("events", &interface.events),
        ] {
            line!(self, "        {field}: &[");
            for message in messages {
                line!(
                    self,
                    "            w::MessageDesc {{ name: \"{}\", since: {}, signature: &[{}], destructor: {} }},",
                    message.name,
                    message.since,
                    signature(self.world, interface, message),
                    message.destructor
                );
            }
            line!(self, "        ],");
        }
        line!(self, "    }};\n");

        for enumeration in &interface.enums {
            self.enumeration(enumeration);
        }
        if BUILTIN.contains(&interface.name.as_str()) || !self.world.server {
            // Handled inside `wire`, or no server side is wanted; only the
            // description and the enums are of use.
            line!(self, "}}\n");
            return;
        }

        self.doc("    ", &interface.summary);
        line!(self, "    #[derive(Clone, PartialEq, Eq, Hash)]");
        line!(self, "    pub struct {handle}(w::Object);\n");
        line!(self, "    impl std::fmt::Debug for {handle} {{");
        line!(
            self,
            "        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{ self.0.fmt(f) }}"
        );
        line!(self, "    }}\n");
        line!(self, "    impl w::Resource for {handle} {{");
        line!(
            self,
            "        fn interface() -> &'static w::Interface {{ &INTERFACE }}"
        );
        line!(
            self,
            "        fn from_object(object: w::Object) -> Self {{ Self(object) }}"
        );
        line!(self, "        fn object(&self) -> &w::Object {{ &self.0 }}");
        line!(self, "    }}\n");

        line!(self, "    impl {handle} {{");
        line!(self, "        pub fn id(&self) -> u32 {{ self.0.id() }}");
        line!(
            self,
            "        pub fn version(&self) -> u32 {{ self.0.version() }}"
        );
        line!(
            self,
            "        pub fn client(&self) -> &w::Client {{ self.0.client() }}"
        );
        line!(
            self,
            "        pub fn is_alive(&self) -> bool {{ self.0.is_alive() }}"
        );
        if interface.enums.iter().any(|e| e.name == "error") {
            line!(
                self,
                "        /// A protocol error on this object, to be returned from a request handler."
            );
            line!(
                self,
                "        pub fn error(&self, code: Error, message: impl Into<String>) -> w::Error {{"
            );
            line!(self, "            self.0.error(code.raw(), message)");
            line!(self, "        }}");
        }
        for (opcode, event) in interface.events.iter().enumerate() {
            self.event(opcode, event);
        }
        line!(self, "    }}\n");

        if interface.requests.is_empty() {
            line!(self, "    impl<S: 'static> w::Handles<S> for {handle} {{");
            line!(
                self,
                "        fn vtable() -> w::Vtable {{ w::Vtable::NO_REQUESTS }}"
            );
            line!(self, "    }}");
        } else {
            self.requests(&handle);
        }
        line!(self, "}}");
        line!(self, "pub use self::{}::{handle};\n", interface.name);
    }

    fn enumeration(&mut self, enumeration: &Enum) {
        let name = camel(&enumeration.name);
        if is_newtype(enumeration) {
            line!(
                self,
                "    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]"
            );
            line!(self, "    pub struct {name}(pub u32);\n");
            line!(self, "    impl {name} {{");
            for entry in &enumeration.entries {
                self.doc("        ", &entry.summary);
                line!(
                    self,
                    "        pub const {}: Self = Self({});",
                    screaming(&entry.name),
                    entry.value
                );
            }
            line!(
                self,
                "        pub fn from_raw(raw: u32) -> Option<Self> {{ Some(Self(raw)) }}"
            );
            line!(self, "        pub fn raw(self) -> u32 {{ self.0 }}");
            line!(
                self,
                "        pub fn contains(self, other: Self) -> bool {{ self.0 & other.0 == other.0 }}"
            );
            line!(self, "    }}\n");
            line!(self, "    impl std::ops::BitOr for {name} {{");
            line!(self, "        type Output = Self;");
            line!(
                self,
                "        fn bitor(self, rhs: Self) -> Self {{ Self(self.0 | rhs.0) }}"
            );
            line!(self, "    }}\n");
        } else {
            line!(
                self,
                "    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]"
            );
            line!(self, "    #[repr(u32)]");
            line!(self, "    pub enum {name} {{");
            for entry in &enumeration.entries {
                self.doc("        ", &entry.summary);
                line!(self, "        {} = {},", camel(&entry.name), entry.value);
            }
            line!(self, "    }}\n");
            line!(self, "    impl {name} {{");
            line!(self, "        pub fn from_raw(raw: u32) -> Option<Self> {{");
            line!(self, "            match raw {{");
            for entry in &enumeration.entries {
                line!(
                    self,
                    "                {} => Some(Self::{}),",
                    entry.value,
                    camel(&entry.name)
                );
            }
            line!(self, "                _ => None,");
            line!(self, "            }}");
            line!(self, "        }}");
            line!(self, "        pub fn raw(self) -> u32 {{ self as u32 }}");
            line!(self, "    }}\n");
        }
    }

    fn event(&mut self, opcode: usize, event: &Message) {
        let mut params = Vec::new();
        let mut writes = Vec::new();
        let mut created = None;
        for arg in &event.args {
            let name = ident(&arg.name);
            let enum_path = self.arg_enum(arg);
            let (ty, write) = match (arg.ty, enum_path) {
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
                        Some(path) => (path.as_str(), "w::Resource::object(o).id()"),
                        None => ("w::Object", "o.id()"),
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
                    let target = arg
                        .interface
                        .as_deref()
                        .and_then(|target| self.handle(target));
                    let path = target.unwrap_or_else(|| {
                        panic!(
                            "{}.{}: new_id without a known interface",
                            self.interface.name, event.name
                        )
                    });
                    created = Some(path);
                    writes.push("m.new_id(created.id());".to_string());
                    continue;
                }
            };
            params.push(format!(", {name}: {ty}"));
            writes.push(format!("{write};"));
        }

        let method = if HANDLE_METHODS.contains(&event.name.as_str()) {
            format!("send_{}", event.name)
        } else {
            ident(&event.name)
        };
        self.doc("        ", &event.summary);
        let params = params.concat();
        match &created {
            Some(path) => {
                line!(
                    self,
                    "        pub fn {method}<S>(&self{params}) -> {path} where {path}: w::Handles<S> {{"
                );
                line!(
                    self,
                    "            let created = self.0.create_server_object(<{path} as w::Resource>::interface(), <{path} as w::Handles<S>>::vtable());"
                );
            }
            None => {
                line!(self, "        pub fn {method}(&self{params}) {{");
                if event.since > 1 {
                    line!(
                        self,
                        "            if self.0.version() < {} {{ return; }}",
                        event.since
                    );
                }
            }
        }
        line!(
            self,
            "            self.0.send({opcode}, |m| {{ {} }});",
            writes.join(" ")
        );
        if event.destructor {
            line!(self, "            self.0.destroy_silent();");
        }
        if let Some(path) = &created {
            line!(
                self,
                "            <{path} as w::Resource>::from_object(created)"
            );
        }
        line!(self, "        }}");
    }

    fn requests(&mut self, handle: &str) {
        let interface = self.interface;

        // Whoever handles this interface must also handle the interfaces of
        // the objects its requests create.
        let mut bounds = vec!["Sized".to_string(), "'static".to_string()];
        for arg in interface.requests.iter().flat_map(|request| &request.args) {
            let Some(target) = arg
                .interface
                .as_deref()
                .filter(|_| arg.ty == ArgType::NewId)
            else {
                continue;
            };
            let has_requests = self
                .world
                .interface(target)
                .is_some_and(|i| !i.requests.is_empty());
            let Some(module) = self.world.server_module(target, "super") else {
                continue;
            };
            let bound = format!("{module}::Requests");
            if has_requests && target != interface.name && !bounds.contains(&bound) {
                bounds.push(bound);
            }
        }

        let mut methods = Vec::new();
        let mut arms = Vec::new();
        for (opcode, request) in interface.requests.iter().enumerate() {
            let mut params = String::new();
            let mut decode = Vec::new();
            let mut call = String::new();
            for arg in &request.args {
                let local = format!("arg_{}", arg.name);
                let (ty, expr) = self.request_arg(request, arg);
                let _ = write!(params, ", {}: {ty}", ident(&arg.name));
                let _ = write!(call, ", {local}");
                decode.push(format!("let {local} = {expr};"));
            }
            let name = ident(&request.name);
            let body = if request.destructor {
                " { Ok(()) }"
            } else {
                ";"
            };
            methods.push((
                request.summary.clone(),
                format!("fn {name}(&mut self, this: &{handle}{params}) -> w::Result{body}"),
            ));
            let destroy = if request.destructor {
                " obj.destroy_requested(state);"
            } else {
                ""
            };
            arms.push(format!(
                "{opcode} => {{ {} r.finish()?; <S as Requests>::{name}(state, &this{call})?;{destroy} }}",
                decode.join(" ")
            ));
        }

        line!(
            self,
            "    /// Requests of `{}`, one method each.",
            interface.name
        );
        line!(self, "    pub trait Requests: {} {{", bounds.join(" + "));
        for (summary, method) in methods {
            self.doc("        ", &summary);
            line!(self, "        {method}");
        }
        line!(
            self,
            "        /// Called once the object is gone, whether destroyed by the client or by its disconnection."
        );
        line!(
            self,
            "        fn destroyed(&mut self, this: &{handle}) {{}}"
        );
        line!(self, "    }}\n");

        line!(self, "    impl<S: Requests> w::Handles<S> for {handle} {{");
        line!(
            self,
            "        fn vtable() -> w::Vtable {{ w::Vtable {{ dispatch: dispatch::<S>, destroyed: destroyed::<S> }} }}"
        );
        line!(self, "    }}\n");
        line!(
            self,
            "    fn dispatch<S: Requests>(state: &mut dyn std::any::Any, obj: &w::Object, opcode: u16, r: &mut w::Reader<'_>) -> w::Result {{"
        );
        line!(
            self,
            "        let state = state.downcast_mut::<S>().expect(\"state type mismatch\");"
        );
        line!(self, "        let this = {handle}(obj.clone());");
        line!(self, "        match opcode {{");
        for arm in arms {
            line!(self, "            {arm}");
        }
        line!(
            self,
            "            _ => return Err(obj.invalid_method(opcode)),"
        );
        line!(self, "        }}");
        line!(self, "        Ok(())");
        line!(self, "    }}\n");
        line!(
            self,
            "    fn destroyed<S: Requests>(state: &mut dyn std::any::Any, obj: &w::Object) {{"
        );
        line!(
            self,
            "        if let Some(state) = state.downcast_mut::<S>() {{ <S as Requests>::destroyed(state, &{handle}(obj.clone())); }}"
        );
        line!(self, "    }}");
    }

    /// Rust type and decoding expression of a request argument.
    fn request_arg(&self, request: &Message, arg: &Arg) -> (String, String) {
        let simple = |ty: &str, expr: &str| (ty.to_string(), expr.to_string());
        match (arg.ty, self.arg_enum(arg)) {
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
            (ArgType::Array, _) => simple("&[u8]", "r.array()?"),
            (ArgType::Fd, _) => simple("std::os::fd::OwnedFd", "r.fd()?"),
            (ArgType::String, _) if arg.allow_null => simple("Option<&str>", "r.opt_str()?"),
            (ArgType::String, _) => simple("&str", "r.str()?"),
            (ArgType::Object, _) => {
                match (
                    arg.interface
                        .as_deref()
                        .and_then(|target| self.handle(target)),
                    arg.allow_null,
                ) {
                    (Some(path), true) => (
                        format!("Option<{path}>"),
                        format!("r.opt_object::<{path}>()?"),
                    ),
                    (Some(path), false) => (path.clone(), format!("r.object::<{path}>()?")),
                    (None, true) => simple("Option<w::Object>", "r.opt_any_object()?"),
                    (None, false) => simple("w::Object", "r.any_object()?"),
                }
            }
            (ArgType::NewId, _) => {
                let target = arg
                    .interface
                    .as_deref()
                    .and_then(|target| self.handle(target));
                let path = target.unwrap_or_else(|| {
                    panic!(
                        "{}.{}: new_id without a known interface",
                        self.interface.name, request.name
                    )
                });
                (
                    path.clone(),
                    format!("r.new_id::<S, {path}>(obj.version())?"),
                )
            }
        }
    }
}
