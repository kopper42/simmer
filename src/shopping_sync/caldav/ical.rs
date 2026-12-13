//! The small part of iCalendar (RFC 5545) a shopping list needs: reading a calendar object
//! into components and properties, changing a few properties of a `VTODO`, and writing it back
//! with every other line as it was.
//!
//! # Reading
//!
//! * **Unfolding** (section 3.1): a line that starts with a space or a tab continues the line
//!   before it; the line break and that one character are removed. Line ends may be CRLF (the
//!   standard) or a bare LF (some servers and many hand-made files). Unfolding works on bytes,
//!   so a writer that folded in the middle of a UTF-8 character is read correctly too.
//! * **A content line** is `NAME *(";" param) ":" value`. A colon or semicolon inside a quoted
//!   parameter value (`ALTREP="http://..."`) does not end the parameters. The name is kept
//!   upper case (names are case-insensitive); the parameters and the value are kept as raw text,
//!   still escaped, so a property Simmer does not touch is written back byte for byte (only its
//!   folding may change).
//! * **Components** nest by `BEGIN:`/`END:`; lines outside any component are dropped.
//!
//! # Text values
//!
//! [`escape_text`] and [`unescape_text`] (section 3.3.11): backslash, semicolon and comma are
//! escaped with a backslash, a line break is `\n` (read as `\n` or `\N`). `CATEGORIES` is a
//! comma-separated list of such texts ([`split_list`]), so an aisle with a comma in it stays one
//! category.
//!
//! # Writing
//!
//! Lines end with CRLF and are folded at 75 octets ([`fold`]): the first physical line holds at
//! most 75 octets, each continuation a space and at most 74 more, and a fold never splits a
//! UTF-8 character.
//!
//! # The VTODO of a shopping item
//!
//! [`todo_of`] finds the one `VTODO` of a calendar object, or says why the object is not a
//! simple task (several `VTODO`s, or a recurring one); such an object is left alone. [`new_object`]
//! makes the object for a new item, [`apply`] changes an existing one (only `SUMMARY`, `STATUS`,
//! `COMPLETED`, `PERCENT-COMPLETE`, `DESCRIPTION` and `CATEGORIES` when Simmer has a value
//! for them, and `LAST-MODIFIED`/`DTSTAMP` when anything changed). See `super` for what each
//! field means.

use chrono::{DateTime, Utc};

/// `PRODID` of what Simmer writes.
pub const PRODID: &str = "-//Simmer//Shopping lists//EN";

/// One property: the name (upper case), the raw parameters (with their leading `;`, or empty)
/// and the raw value (still escaped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub params: String,
    pub value: String,
}

impl Property {
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Property { name: name.to_ascii_uppercase(), params: String::new(), value: value.into() }
    }

    /// The value read as text.
    pub fn text(&self) -> String {
        unescape_text(&self.value)
    }

    /// The content line, unfolded.
    pub fn line(&self) -> String {
        format!("{}{}:{}", self.name, self.params, self.value)
    }
}

/// One component (`VCALENDAR`, `VTODO`, `VALARM`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub name: String,
    pub props: Vec<Property>,
    pub subs: Vec<Component>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Component { name: name.to_ascii_uppercase(), props: vec![], subs: vec![] }
    }

    /// The first property of this name.
    pub fn get(&self, name: &str) -> Option<&Property> {
        self.props.iter().find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// The text of the first property of this name.
    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(Property::text)
    }

    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Remove every property of this name. True when there was one.
    pub fn remove(&mut self, name: &str) -> bool {
        let n = self.props.len();
        self.props.retain(|p| !p.name.eq_ignore_ascii_case(name));
        n != self.props.len()
    }

    /// Make the property `name` have the raw value `value`: the first one keeps its place (and
    /// its parameters, when the value is the same), any others go. True when anything changed.
    pub fn set_raw(&mut self, name: &str, value: &str) -> bool {
        let count = self.props.iter().filter(|p| p.name.eq_ignore_ascii_case(name)).count();
        match self.props.iter().position(|p| p.name.eq_ignore_ascii_case(name)) {
            Some(i) if count == 1 && self.props[i].value == value => false,
            Some(i) => {
                let same = self.props[i].value == value;
                let mut first = true;
                self.props.retain(|p| {
                    if !p.name.eq_ignore_ascii_case(name) {
                        return true;
                    }
                    std::mem::take(&mut first)
                });
                let p = &mut self.props[i];
                if !same {
                    // parameters such as ALTREP or LANGUAGE described the old value
                    p.params.clear();
                    p.value = value.to_string();
                }
                true
            }
            None => {
                self.props.push(Property::new(name, value));
                true
            }
        }
    }

    /// [`Component::set_raw`] with a text value, escaped.
    pub fn set_text(&mut self, name: &str, value: &str) -> bool {
        if self.get(name).is_some_and(|p| p.text() == value) && self.props.iter().filter(|p| p.name.eq_ignore_ascii_case(name)).count() == 1 {
            return false;
        }
        self.set_raw(name, &escape_text(value))
    }

    /// Write the component, CRLF line ends, folded.
    pub fn write(&self, out: &mut String) {
        out.push_str(&fold(&format!("BEGIN:{}", self.name)));
        for p in &self.props {
            out.push_str(&fold(&p.line()));
        }
        for s in &self.subs {
            s.write(out);
        }
        out.push_str(&fold(&format!("END:{}", self.name)));
    }

    pub fn to_ics(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
}

/// The logical lines of a calendar object (see the module documentation).
pub fn unfold(data: &[u8]) -> Vec<String> {
    let mut lines: Vec<Vec<u8>> = vec![];
    for raw in data.split(|b| *b == b'\n') {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        match raw.first() {
            Some(b' ' | b'\t') if !lines.is_empty() => lines.last_mut().expect("a line").extend_from_slice(&raw[1..]),
            _ => lines.push(raw.to_vec()),
        }
    }
    lines.into_iter().filter(|l| !l.iter().all(|b| b.is_ascii_whitespace())).map(|l| String::from_utf8_lossy(&l).into_owned()).collect()
}

/// One content line into a property; `None` when it has no colon.
pub fn parse_line(line: &str) -> Option<Property> {
    let name_end = line.find([';', ':'])?;
    let name = line[..name_end].trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut in_quote = false;
    let mut colon = None;
    for (i, c) in line[name_end..].char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            ':' if !in_quote => {
                colon = Some(name_end + i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    Some(Property { name, params: line[name_end..colon].to_string(), value: line[colon + 1..].to_string() })
}

/// Read a calendar object: its first top-level component (normally the `VCALENDAR`).
pub fn parse(data: &[u8]) -> Result<Component, String> {
    let mut stack: Vec<Component> = vec![];
    for line in unfold(data) {
        let Some(p) = parse_line(&line) else { continue };
        match p.name.as_str() {
            "BEGIN" => stack.push(Component::new(p.value.trim())),
            "END" => {
                let Some(c) = stack.pop() else { continue };
                if !c.name.eq_ignore_ascii_case(p.value.trim()) {
                    return Err(format!("END:{} closes BEGIN:{}", p.value.trim(), c.name));
                }
                match stack.last_mut() {
                    Some(parent) => parent.subs.push(c),
                    None => return Ok(c),
                }
            }
            _ => {
                if let Some(top) = stack.last_mut() {
                    top.props.push(p);
                }
            }
        }
    }
    Err(match stack.first() {
        Some(c) => format!("BEGIN:{} is never closed", c.name),
        None => "no BEGIN:VCALENDAR".into(),
    })
}

/// A text value, escaped (RFC 5545 section 3.3.11).
pub fn escape_text(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => o.push_str("\\\\"),
            ';' => o.push_str("\\;"),
            ',' => o.push_str("\\,"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                o.push_str("\\n");
            }
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o
}

/// A text value, unescaped. An unknown escape (`\:` from a careless writer) gives the
/// character itself.
pub fn unescape_text(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => o.push('\n'),
            Some(x) => o.push(x),
            None => o.push('\\'),
        }
    }
    o
}

/// The texts of a list value such as `CATEGORIES`, split at the commas that are not escaped.
pub fn split_list(raw: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut esc = false;
    for c in raw.chars() {
        if esc {
            cur.push('\\');
            cur.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == ',' {
            out.push(unescape_text(&std::mem::take(&mut cur)));
        } else {
            cur.push(c);
        }
    }
    if esc {
        cur.push('\\');
    }
    out.push(unescape_text(&cur));
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// One logical line as physical lines: at most 75 octets each, continuations start with a
/// space, every line ends with CRLF, and no UTF-8 character is split.
pub fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3 + 2);
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
    out
}

/// A UTC date-time value (`20261212T092200Z`).
pub fn utc(t: DateTime<Utc>) -> String {
    t.format("%Y%m%dT%H%M%SZ").to_string()
}

/// Why a calendar object is not a simple task Simmer can keep in step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotATask {
    /// No VTODO in it.
    NoTodo,
    /// More than one VTODO (a recurring task with changed instances, or several tasks).
    Several,
    /// A recurring task (RRULE, RDATE or RECURRENCE-ID).
    Recurring,
}

/// The one VTODO of a calendar object (see the module documentation).
pub fn todo_of(cal: &Component) -> Result<&Component, NotATask> {
    let mut todos = cal.subs.iter().filter(|c| c.name == "VTODO");
    let t = todos.next().ok_or(NotATask::NoTodo)?;
    if todos.next().is_some() {
        return Err(NotATask::Several);
    }
    if t.has("RRULE") || t.has("RDATE") || t.has("RECURRENCE-ID") {
        return Err(NotATask::Recurring);
    }
    Ok(t)
}

/// [`todo_of`], to change it.
pub fn todo_of_mut(cal: &mut Component) -> Result<&mut Component, NotATask> {
    todo_of(cal)?;
    Ok(cal.subs.iter_mut().find(|c| c.name == "VTODO").expect("checked above"))
}

/// The task is done: `STATUS:COMPLETED`, or no `STATUS` but a `COMPLETED` time.
pub fn is_completed(todo: &Component) -> bool {
    match todo.text("STATUS") {
        Some(s) => s.trim().eq_ignore_ascii_case("COMPLETED"),
        None => todo.has("COMPLETED"),
    }
}

/// What Simmer writes into a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields<'a> {
    pub summary: &'a str,
    pub completed: bool,
    /// `None`: leave the task's description as it is.
    pub description: Option<&'a str>,
    /// `None`: leave the task's categories as they are.
    pub category: Option<&'a str>,
}

/// Change a VTODO to carry `f`; every other property and sub-component stays. True when
/// anything changed (then `LAST-MODIFIED` and `DTSTAMP` are `now`).
pub fn apply(todo: &mut Component, f: &Fields<'_>, now: DateTime<Utc>) -> bool {
    let mut changed = todo.set_text("SUMMARY", f.summary);
    let was = is_completed(todo);
    if f.completed {
        changed |= todo.set_raw("STATUS", "COMPLETED");
        if !was || !todo.has("COMPLETED") {
            changed |= todo.set_raw("COMPLETED", &utc(now));
        }
        changed |= todo.set_raw("PERCENT-COMPLETE", "100");
    } else if was {
        todo.set_raw("STATUS", "NEEDS-ACTION");
        todo.remove("COMPLETED");
        todo.remove("PERCENT-COMPLETE");
        changed = true;
    }
    if let Some(d) = f.description {
        changed |= todo.set_text("DESCRIPTION", d);
    }
    if let Some(c) = f.category {
        changed |= todo.set_text("CATEGORIES", c);
    }
    if changed {
        todo.set_raw("LAST-MODIFIED", &utc(now));
        todo.set_raw("DTSTAMP", &utc(now));
    }
    changed
}

/// The calendar object of a new task.
pub fn new_object(uid: &str, f: &Fields<'_>, now: DateTime<Utc>) -> Component {
    let mut cal = Component::new("VCALENDAR");
    cal.props.push(Property::new("VERSION", "2.0"));
    cal.props.push(Property::new("PRODID", PRODID));
    let mut t = Component::new("VTODO");
    t.props.push(Property::new("UID", escape_text(uid)));
    t.props.push(Property::new("DTSTAMP", utc(now)));
    t.props.push(Property::new("CREATED", utc(now)));
    t.props.push(Property::new("LAST-MODIFIED", utc(now)));
    t.props.push(Property::new("SUMMARY", escape_text(f.summary)));
    t.props.push(Property::new("STATUS", "NEEDS-ACTION"));
    apply(&mut t, f, now);
    // apply() moved LAST-MODIFIED and DTSTAMP to now, which they are already
    cal.subs.push(t);
    cal
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 12, 9, 22, 0).unwrap()
    }

    #[test]
    fn folding_keeps_lines_at_75_octets_and_characters_whole() {
        let long = format!("SUMMARY:{}", "é".repeat(60));
        let f = fold(&long);
        for l in f.split("\r\n").filter(|l| !l.is_empty()) {
            assert!(l.len() <= 75, "{} octets: {l:?}", l.len());
        }
        assert!(f.ends_with("\r\n") && !f.ends_with("\r\n\r\n"));
        assert_eq!(unfold(f.as_bytes()), vec![long.clone()]);
        // exactly 75 is one line
        let l75 = "X".repeat(75);
        assert_eq!(fold(&l75), format!("{l75}\r\n"));
        assert_eq!(fold(&"X".repeat(76)), format!("{l75}\r\n X\r\n"));
        // a writer that folded inside a UTF-8 character, with bare LF and tab continuations
        let mut bytes = b"BEGIN:VCALENDAR\nBEGIN:VTODO\nSUMMARY:Cr\xC3".to_vec();
        bytes.extend_from_slice(b"\n \xA8me fra\n\tiche\nEND:VTODO\nEND:VCALENDAR\n");
        let c = parse(&bytes).unwrap();
        assert_eq!(c.subs[0].text("SUMMARY").as_deref(), Some("Crème fraiche"));
    }

    #[test]
    fn escaping_both_ways() {
        let s = "Milk, eggs; flour\\sugar\nline two";
        let e = escape_text(s);
        assert_eq!(e, "Milk\\, eggs\\; flour\\\\sugar\\nline two");
        assert_eq!(unescape_text(&e), s);
        assert_eq!(unescape_text("a\\Nb\\:c"), "a\nb:c");
        assert_eq!(escape_text("a\r\nb"), "a\\nb");
        assert_eq!(split_list("Dairy\\, eggs,Bakery,,"), vec!["Dairy, eggs", "Bakery"]);
        let p = parse_line("DESCRIPTION;ALTREP=\"http://example.org/a:b;c\";LANGUAGE=en:x:y").unwrap();
        assert_eq!((p.name.as_str(), p.params.as_str(), p.value.as_str()), ("DESCRIPTION", ";ALTREP=\"http://example.org/a:b;c\";LANGUAGE=en", "x:y"));
        assert_eq!(parse_line("summary:a").unwrap().name, "SUMMARY");
        assert!(parse_line("no colon here").is_none());
    }

    const PHONE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//iOS 18//EN\r\nBEGIN:VTODO\r\nUID:abc-1\r\nDTSTAMP:20261201T100000Z\r\n\
CREATED:20261201T100000Z\r\nSUMMARY:2 lemons\r\nX-APPLE-SORT-ORDER:123456\r\nPRIORITY:1\r\nDUE;VALUE=DATE:20261213\r\nDESCRIPTION;LANGUAGE=en:old \r\n note\r\n\
STATUS:NEEDS-ACTION\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Reminder\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    #[test]
    fn unknown_properties_and_alarms_survive_a_change() {
        let mut cal = parse(PHONE.as_bytes()).unwrap();
        assert_eq!(cal.subs[0].text("DESCRIPTION").as_deref(), Some("old note"));
        // nothing to change: nothing changes
        let same = Fields { summary: "2 lemons", completed: false, description: None, category: None };
        assert!(!apply(todo_of_mut(&mut cal).unwrap(), &same, now()));
        assert_eq!(cal.to_ics().replace("\r\n ", ""), PHONE.replace("\r\n ", ""));
        // tick and retitle
        let f = Fields { summary: "3 lemons, organic", completed: true, description: Some("For: Soup"), category: Some("Fruit & veg") };
        assert!(apply(todo_of_mut(&mut cal).unwrap(), &f, now()));
        let out = cal.to_ics();
        for keep in ["X-APPLE-SORT-ORDER:123456", "PRIORITY:1", "DUE;VALUE=DATE:20261213", "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Reminder\r\nEND:VALARM", "UID:abc-1", "CREATED:20261201T100000Z", "PRODID:-//Apple Inc.//iOS 18//EN"] {
            assert!(out.contains(keep), "{keep:?} kept in {out}");
        }
        for set in ["SUMMARY:3 lemons\\, organic", "STATUS:COMPLETED", "COMPLETED:20261212T092200Z", "PERCENT-COMPLETE:100", "DESCRIPTION:For: Soup", "CATEGORIES:Fruit & veg", "LAST-MODIFIED:20261212T092200Z", "DTSTAMP:20261212T092200Z"] {
            assert!(out.contains(set), "{set:?} in {out}");
        }
        assert!(!out.contains("LANGUAGE=en"), "the parameters of a changed value go");
        let back = parse(out.as_bytes()).unwrap();
        let t = todo_of(&back).unwrap();
        assert!(is_completed(t));
        assert_eq!(t.text("SUMMARY").as_deref(), Some("3 lemons, organic"));
        // untick
        let mut back = back.clone();
        let f = Fields { summary: "3 lemons, organic", completed: false, description: Some("For: Soup"), category: Some("Fruit & veg") };
        assert!(apply(todo_of_mut(&mut back).unwrap(), &f, now()));
        let t = todo_of(&back).unwrap();
        assert!(!is_completed(t) && !t.has("COMPLETED") && !t.has("PERCENT-COMPLETE"));
        assert_eq!(t.text("STATUS").as_deref(), Some("NEEDS-ACTION"));
    }

    #[test]
    fn a_new_task_and_what_is_not_a_task() {
        let long = "Crème fraîche; 200 ml, full fat ".repeat(3);
        let f = Fields { summary: long.trim(), completed: false, description: Some("For: Tart\nFor: Soup"), category: Some("Dairy, eggs") };
        let cal = new_object("1b4e28ba-2fa1-11d2-883f-0016d3cca427", &f, now());
        let ics = cal.to_ics();
        assert!(ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Simmer//Shopping lists//EN\r\nBEGIN:VTODO\r\nUID:1b4e28ba-2fa1-11d2-883f-0016d3cca427\r\n"), "{ics}");
        assert!(ics.lines().all(|l| l.len() <= 76), "{ics}");
        assert!(!ics.replace("\r\n", "").contains('\n'), "only CRLF line ends");
        let back = parse(ics.as_bytes()).unwrap();
        let t = todo_of(&back).unwrap();
        assert_eq!(t.text("SUMMARY").as_deref(), Some(f.summary));
        assert_eq!(t.text("DESCRIPTION").as_deref(), Some("For: Tart\nFor: Soup"));
        assert_eq!(split_list(&t.get("CATEGORIES").unwrap().value), vec!["Dairy, eggs"]);
        assert!(!is_completed(t) && t.has("CREATED") && t.has("DTSTAMP") && t.has("LAST-MODIFIED"));
        let done = new_object("u2", &Fields { completed: true, ..f.clone() }, now());
        assert!(is_completed(todo_of(&done).unwrap()));

        let rec = "BEGIN:VCALENDAR\nBEGIN:VTODO\nUID:r\nRRULE:FREQ=WEEKLY\nEND:VTODO\nEND:VCALENDAR\n";
        assert_eq!(todo_of(&parse(rec.as_bytes()).unwrap()), Err(NotATask::Recurring));
        let two = "BEGIN:VCALENDAR\nBEGIN:VTODO\nUID:a\nEND:VTODO\nBEGIN:VTODO\nUID:a\nEND:VTODO\nEND:VCALENDAR\n";
        assert_eq!(todo_of(&parse(two.as_bytes()).unwrap()), Err(NotATask::Several));
        let ev = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nEND:VEVENT\nEND:VCALENDAR\n";
        assert_eq!(todo_of(&parse(ev.as_bytes()).unwrap()), Err(NotATask::NoTodo));
        assert!(parse(b"BEGIN:VCALENDAR\nBEGIN:VTODO\nEND:VCALENDAR\n").is_err());
        assert!(parse(b"BEGIN:VCALENDAR\n").is_err());
        // completed without STATUS
        let c = parse(b"BEGIN:VCALENDAR\nBEGIN:VTODO\nCOMPLETED:20261201T000000Z\nEND:VTODO\nEND:VCALENDAR\n").unwrap();
        assert!(is_completed(todo_of(&c).unwrap()));
    }
}
