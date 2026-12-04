use std::fmt;

/// Wire type of a message argument.
#[derive(Debug, Clone, Copy)]
pub enum ArgKind {
    Int,
    Uint,
    Fixed,
    String,
    Object,
    /// A new object and its interface. The interface is `None` only for
    /// `wl_registry.bind`, where it is named by the preceding arguments.
    NewId(Option<&'static Interface>),
    Array,
    Fd,
}

/// Static description of a request or an event.
#[derive(Debug)]
pub struct MessageDesc {
    pub name: &'static str,
    pub since: u32,
    pub signature: &'static [ArgKind],
    pub destructor: bool,
}

/// Static description of an interface.
pub struct Interface {
    pub name: &'static str,
    pub version: u32,
    pub requests: &'static [MessageDesc],
    pub events: &'static [MessageDesc],
}

// Interfaces refer to each other, so only the name is printed.
impl fmt::Debug for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

const fn msg(name: &'static str, signature: &'static [ArgKind]) -> MessageDesc {
    MessageDesc {
        name,
        since: 1,
        signature,
        destructor: false,
    }
}

pub(crate) static DISPLAY: Interface = Interface {
    name: "wl_display",
    version: 1,
    requests: &[
        msg("sync", &[ArgKind::NewId(Some(&CALLBACK))]),
        msg("get_registry", &[ArgKind::NewId(Some(&REGISTRY))]),
    ],
    events: &[
        msg("error", &[ArgKind::Object, ArgKind::Uint, ArgKind::String]),
        msg("delete_id", &[ArgKind::Uint]),
    ],
};

pub(crate) static REGISTRY: Interface = Interface {
    name: "wl_registry",
    version: 1,
    requests: &[msg(
        "bind",
        &[
            ArgKind::Uint,
            ArgKind::String,
            ArgKind::Uint,
            ArgKind::NewId(None),
        ],
    )],
    events: &[
        msg("global", &[ArgKind::Uint, ArgKind::String, ArgKind::Uint]),
        msg("global_remove", &[ArgKind::Uint]),
    ],
};

pub(crate) static CALLBACK: Interface = Interface {
    name: "wl_callback",
    version: 1,
    requests: &[],
    events: &[MessageDesc {
        name: "done",
        since: 1,
        signature: &[ArgKind::Uint],
        destructor: true,
    }],
};
