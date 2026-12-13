//! The little XML of WebDAV and CalDAV: reading a `multistatus` answer (RFC 4918 section 14.16)
//! into a small tree, and escaping text for the request bodies, which are written by hand.
//!
//! Servers name the namespaces as they like (`d:`, `D:`, a default `xmlns="DAV:"`, `cal:`), so
//! every element is known by its namespace URI and its local name, never by its prefix. The
//! reader is quick-xml's namespace-aware one; the tree keeps, per element, the namespace, the
//! local name, the attributes (by local name), the children and the text directly inside it
//! (character references such as `&#13;` and the five named entities resolved, CDATA taken
//! as it is). Comments, processing instructions and a document type are skipped.
//!
//! [`multistatus`] turns the tree into [`Response`]s: the `href` (as written by the server),
//! the response's own `status` (a `sync-collection` answer marks a deleted member with
//! `404`), and the properties of each `propstat` with its status. [`Response::prop`] gives a
//! property only from a 2xx propstat, so a property the server reports as `404 Not Found` is
//! absent, as it should be.

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::NsReader;

/// The WebDAV namespace.
pub const DAV: &str = "DAV:";
/// The CalDAV namespace (RFC 4791).
pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
/// Apple's calendarserver namespace, for `getctag`.
pub const CS: &str = "http://calendarserver.org/ns/";

/// One element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct El {
    /// The namespace URI; empty when the name is in no namespace.
    pub ns: String,
    pub name: String,
    /// The attributes, by local name.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<El>,
    /// The text directly inside the element, untrimmed.
    pub text: String,
}

impl El {
    pub fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }

    /// The first child of this name.
    pub fn child(&self, ns: &str, name: &str) -> Option<&El> {
        self.children.iter().find(|c| c.is(ns, name))
    }

    /// The children of this name.
    pub fn all<'a>(&'a self, ns: &'a str, name: &'a str) -> impl Iterator<Item = &'a El> + 'a {
        self.children.iter().filter(move |c| c.is(ns, name))
    }

    /// The first element of this name below this one, depth first.
    pub fn find(&self, ns: &str, name: &str) -> Option<&El> {
        for c in &self.children {
            if c.is(ns, name) {
                return Some(c);
            }
            if let Some(x) = c.find(ns, name) {
                return Some(x);
            }
        }
        None
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The text, trimmed; `None` when empty.
    pub fn trimmed(&self) -> Option<String> {
        let t = self.text.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    /// The text of the first `DAV:href` child, trimmed.
    pub fn href(&self) -> Option<String> {
        self.child(DAV, "href").and_then(El::trimmed)
    }
}

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    })
}

/// Read a document into its root element.
pub fn parse(text: &str) -> Result<El, String> {
    let mut r = NsReader::from_str(text);
    r.config_mut().expand_empty_elements = true;
    let mut stack: Vec<El> = vec![];
    let mut root: Option<El> = None;
    loop {
        let (ns, ev) = r.read_resolved_event().map_err(|e| format!("not XML: {e}"))?;
        let ns = match ns {
            ResolveResult::Bound(n) => n.0.to_string(),
            _ => String::new(),
        };
        match ev {
            Event::Start(e) => {
                let mut el = El { ns, name: e.local_name().as_ref().to_string(), ..El::default() };
                for a in e.attributes().flatten() {
                    let key = a.key.local_name().as_ref().to_string();
                    if a.key.as_ref() == "xmlns" || a.key.as_ref().starts_with("xmlns:") {
                        continue;
                    }
                    let value = a.normalized_value(quick_xml::XmlVersion::default()).map(|v| v.into_owned()).unwrap_or_else(|_| a.value.to_string());
                    el.attrs.push((key, value));
                }
                stack.push(el);
            }
            Event::End(_) => {
                let el = stack.pop().ok_or("an end tag without a start")?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(el),
                    None => {
                        root.get_or_insert(el);
                    }
                }
            }
            Event::Text(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Event::GeneralRef(g) => {
                let c = match g.resolve_char_ref() {
                    Ok(Some(c)) => Some(c),
                    Ok(None) => named_entity(&g),
                    Err(e) => return Err(format!("a bad character reference: {e}")),
                };
                if let Some(top) = stack.last_mut() {
                    match c {
                        Some(c) => top.text.push(c),
                        None => {
                            top.text.push('&');
                            top.text.push_str(&g);
                            top.text.push(';');
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("the document ends inside an element".into());
    }
    root.ok_or_else(|| "an empty document".into())
}

/// Text for an XML element or attribute value.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c => o.push(c),
        }
    }
    o
}

/// The number of a status line (`HTTP/1.1 404 Not Found` gives 404).
pub fn status_code(line: &str) -> Option<u16> {
    line.split_whitespace().nth(1).and_then(|c| c.parse().ok())
}

/// One `response` of a multistatus.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Response {
    /// The first `href`, as the server wrote it.
    pub href: String,
    /// The response's own `status`, when it has one instead of propstats.
    pub status: Option<u16>,
    /// The `prop` element of each `propstat`, with the propstat's status.
    pub propstats: Vec<(u16, El)>,
    /// The `error` element of the response, if any.
    pub error: Option<El>,
}

impl Response {
    /// A property from a 2xx propstat.
    pub fn prop(&self, ns: &str, name: &str) -> Option<&El> {
        self.propstats.iter().filter(|(s, _)| (200..300).contains(s)).find_map(|(_, p)| p.child(ns, name))
    }

    /// The trimmed text of a property.
    pub fn text(&self, ns: &str, name: &str) -> Option<String> {
        self.prop(ns, name).and_then(El::trimmed)
    }
}

/// A multistatus answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Multistatus {
    pub responses: Vec<Response>,
    /// The `sync-token` of a `sync-collection` answer.
    pub sync_token: Option<String>,
}

/// Read a multistatus answer (RFC 4918 section 14.16, RFC 6578 section 6.4).
pub fn multistatus(text: &str) -> Result<Multistatus, String> {
    let root = parse(text)?;
    if !root.is(DAV, "multistatus") {
        return Err(format!("expected a DAV:multistatus, got {}:{}", root.ns, root.name));
    }
    let mut out = Multistatus { sync_token: root.child(DAV, "sync-token").and_then(El::trimmed), ..Default::default() };
    for r in root.all(DAV, "response") {
        let Some(href) = r.href() else { continue };
        let status = r.child(DAV, "status").and_then(|s| status_code(&s.text));
        let propstats = r
            .all(DAV, "propstat")
            .filter_map(|ps| {
                let code = ps.child(DAV, "status").and_then(|s| status_code(&s.text)).unwrap_or(200);
                ps.child(DAV, "prop").map(|p| (code, p.clone()))
            })
            .collect();
        out.responses.push(Response { href, status, propstats, error: r.child(DAV, "error").cloned() });
    }
    Ok(out)
}

/// The names of the preconditions in a `DAV:error` body (`valid-sync-token`, `no-uid-conflict`),
/// empty when the body is no such document.
pub fn error_conditions(text: &str) -> Vec<String> {
    match parse(text) {
        Ok(root) if root.is(DAV, "error") => root.children.iter().map(|c| c.name.clone()).collect(),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_are_by_uri_not_by_prefix() {
        let a = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/">
<d:response><d:href>/cal/u/shop%40ping/</d:href><d:propstat><d:prop><d:displayname>Shop &amp; more</d:displayname><cs:getctag>"7"</cs:getctag>
<cal:supported-calendar-component-set><cal:comp name="VTODO"/></cal:supported-calendar-component-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
<d:propstat><d:prop><d:sync-token/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
<d:sync-token>http://example.org/sync/3</d:sync-token></d:multistatus>"#;
        let b = r#"<multistatus xmlns="DAV:"><response><href> /cal/u/shop%40ping/ </href><propstat><prop><displayname>Shop &amp; more</displayname>
<getctag xmlns="http://calendarserver.org/ns/">"7"</getctag><C:supported-calendar-component-set xmlns:C="urn:ietf:params:xml:ns:caldav"><C:comp name="VTODO"></C:comp></C:supported-calendar-component-set>
</prop><status>HTTP/1.1 200 OK</status></propstat><propstat><prop><sync-token/></prop><status>HTTP/1.1 404 Not Found</status></propstat></response><sync-token>http://example.org/sync/3</sync-token></multistatus>"#;
        for doc in [a, b] {
            let m = multistatus(doc).unwrap();
            assert_eq!(m.sync_token.as_deref(), Some("http://example.org/sync/3"));
            let r = &m.responses[0];
            assert_eq!(r.href, "/cal/u/shop%40ping/");
            assert_eq!(r.text(DAV, "displayname").as_deref(), Some("Shop & more"));
            assert_eq!(r.text(CS, "getctag").as_deref(), Some("\"7\""));
            assert_eq!(r.prop(DAV, "sync-token"), None, "a property in a 404 propstat is absent");
            let comps = r.prop(CALDAV, "supported-calendar-component-set").unwrap();
            assert_eq!(comps.all(CALDAV, "comp").filter_map(|c| c.attr("name")).collect::<Vec<_>>(), vec!["VTODO"]);
        }
    }

    #[test]
    fn calendar_data_keeps_its_line_ends_and_references() {
        let d = "<D:multistatus xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:response><D:href>/a.ics</D:href><D:status>HTTP/1.1 404 Not Found</D:status></D:response>\
<D:response><D:href>/b.ics</D:href><D:propstat><D:prop><D:getetag>\"x\"</D:getetag><C:calendar-data>BEGIN:VCALENDAR&#13;\nSUMMARY:a &lt;b&gt;&#13;\n</C:calendar-data></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>\
<D:response><D:href>/c.ics</D:href><D:propstat><D:prop><C:calendar-data><![CDATA[BEGIN:VCALENDAR\r\nX:<&>\r\n]]></C:calendar-data></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>";
        let m = multistatus(d).unwrap();
        assert_eq!(m.responses[0].status, Some(404));
        assert_eq!(m.responses[1].prop(CALDAV, "calendar-data").unwrap().text, "BEGIN:VCALENDAR\r\nSUMMARY:a <b>\r\n");
        assert_eq!(m.responses[2].prop(CALDAV, "calendar-data").unwrap().text, "BEGIN:VCALENDAR\r\nX:<&>\r\n");
        assert_eq!(error_conditions(r#"<d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#), vec!["valid-sync-token"]);
        assert!(error_conditions("<html>no</html>").is_empty());
        assert!(multistatus("<a><b></a>").is_err());
        assert_eq!(escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
    }
}
