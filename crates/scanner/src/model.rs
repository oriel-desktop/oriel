pub struct Protocol {
    /// Name of the module the generated code is included in, directly under
    /// the crate root. Other protocols refer to it by this name.
    pub module: String,
    pub interfaces: Vec<Interface>,
}

/// All protocols generated together, seen from one of them.
#[derive(Clone, Copy)]
pub struct World<'a> {
    pub protocols: &'a [Protocol],
    pub current: &'a Protocol,
    /// Whether the server side is generated too, or only the client's.
    pub server: bool,
}

impl<'a> World<'a> {
    /// Looks an interface up in any of the protocols.
    pub fn interface(&self, name: &str) -> Option<&'a Interface> {
        self.owner(name)?.interface(name)
    }

    fn owner(&self, name: &str) -> Option<&'a Protocol> {
        let mut all = std::iter::once(self.current).chain(self.protocols);
        all.find(|protocol| protocol.interface(name).is_some())
    }

    /// Path of the server-side module of an interface. `up` leads from the
    /// module using the path to the root of its own protocol.
    pub fn server_module(&self, name: &str, up: &str) -> Option<String> {
        let owner = self.owner(name)?;
        Some(if std::ptr::eq(owner, self.current) {
            format!("{up}::{name}")
        } else {
            format!("crate::{}::{name}", owner.module)
        })
    }

    /// Path of the client-side module of an interface, as seen from another
    /// client-side interface module.
    pub fn client_module(&self, name: &str) -> Option<String> {
        let owner = self.owner(name)?;
        Some(if std::ptr::eq(owner, self.current) {
            format!("super::{name}")
        } else {
            format!("crate::{}::client::{name}", owner.module)
        })
    }
}

pub struct Interface {
    pub name: String,
    pub version: u32,
    pub summary: String,
    pub requests: Vec<Message>,
    pub events: Vec<Message>,
    pub enums: Vec<Enum>,
}

pub struct Message {
    pub name: String,
    pub since: u32,
    pub destructor: bool,
    pub summary: String,
    pub args: Vec<Arg>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArgType {
    Int,
    Uint,
    Fixed,
    String,
    Object,
    NewId,
    Array,
    Fd,
}

pub struct Arg {
    pub name: String,
    pub ty: ArgType,
    pub interface: Option<String>,
    pub allow_null: bool,
    pub enumeration: Option<String>,
}

pub struct Enum {
    pub name: String,
    pub bitfield: bool,
    pub entries: Vec<Entry>,
}

pub struct Entry {
    pub name: String,
    pub value: u32,
    pub summary: String,
}

impl Protocol {
    pub fn interface(&self, name: &str) -> Option<&Interface> {
        self.interfaces
            .iter()
            .find(|interface| interface.name == name)
    }
}
