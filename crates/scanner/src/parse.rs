use roxmltree::{Document, Node, ParsingOptions};

use crate::model::*;

pub fn parse(module: &str, xml: &str) -> Result<Protocol, String> {
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options).map_err(|err| err.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name("protocol") {
        return Err("root element is not <protocol>".into());
    }
    let interfaces = children(root, "interface")
        .map(interface)
        .collect::<Result<_, _>>()?;
    Ok(Protocol {
        module: module.to_string(),
        interfaces,
    })
}

fn children<'a>(node: Node<'a, 'a>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    node.children().filter(move |child| child.has_tag_name(tag))
}

fn attr<'a>(node: Node<'a, 'a>, name: &str) -> Result<&'a str, String> {
    node.attribute(name)
        .ok_or_else(|| format!("<{}> is missing attribute `{name}`", node.tag_name().name()))
}

fn number(text: &str) -> Result<u32, String> {
    let parsed = match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| format!("invalid number `{text}`"))
}

fn summary(node: Node) -> String {
    let own = node.attribute("summary");
    let described = children(node, "description")
        .next()
        .and_then(|d| d.attribute("summary"));
    own.or(described).unwrap_or_default().to_string()
}

fn interface(node: Node) -> Result<Interface, String> {
    Ok(Interface {
        name: attr(node, "name")?.to_string(),
        version: number(attr(node, "version")?)?,
        summary: summary(node),
        requests: children(node, "request")
            .map(message)
            .collect::<Result<_, _>>()?,
        events: children(node, "event")
            .map(message)
            .collect::<Result<_, _>>()?,
        enums: children(node, "enum")
            .map(enumeration)
            .collect::<Result<_, _>>()?,
    })
}

fn message(node: Node) -> Result<Message, String> {
    Ok(Message {
        name: attr(node, "name")?.to_string(),
        since: node
            .attribute("since")
            .map(number)
            .transpose()?
            .unwrap_or(1),
        destructor: node.attribute("type") == Some("destructor"),
        summary: summary(node),
        args: children(node, "arg").map(arg).collect::<Result<_, _>>()?,
    })
}

fn arg(node: Node) -> Result<Arg, String> {
    let ty = match attr(node, "type")? {
        "int" => ArgType::Int,
        "uint" => ArgType::Uint,
        "fixed" => ArgType::Fixed,
        "string" => ArgType::String,
        "object" => ArgType::Object,
        "new_id" => ArgType::NewId,
        "array" => ArgType::Array,
        "fd" => ArgType::Fd,
        other => return Err(format!("unknown argument type `{other}`")),
    };
    Ok(Arg {
        name: attr(node, "name")?.to_string(),
        ty,
        interface: node.attribute("interface").map(str::to_string),
        allow_null: node.attribute("allow-null") == Some("true"),
        enumeration: node.attribute("enum").map(str::to_string),
    })
}

fn enumeration(node: Node) -> Result<Enum, String> {
    let entries = children(node, "entry")
        .map(|entry| {
            Ok(Entry {
                name: attr(entry, "name")?.to_string(),
                value: number(attr(entry, "value")?)?,
                summary: summary(entry),
            })
        })
        .collect::<Result<_, String>>()?;
    Ok(Enum {
        name: attr(node, "name")?.to_string(),
        bitfield: node.attribute("bitfield") == Some("true"),
        entries,
    })
}
