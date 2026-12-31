//! CalDAV, for the calendars and task lists on a server such as Nextcloud:
//! finding them from the server's address, and adding, finding and removing
//! what's on them. The protocol only: the account Ari keeps, and what skills
//! see of it, are in `calendar`.
//!
//! Times go to the server in UTC, so what Ari writes needs no timezone
//! definitions. Times read back in a named zone go through GLib's timezone
//! database.

use std::time::Duration;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};
use reqwest::blocking::{Client as Http, Response};
use reqwest::{Method, StatusCode, Url};
use sha2::{Digest, Sha256};
use tracing::debug;

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";
const XML: &str = "application/xml; charset=utf-8";
const PRODID: &str = "PRODID:-//Ari//Ari for Linux//EN";
const DAY_MS: i64 = 86_400_000;

const PRINCIPAL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:"><D:prop><D:current-user-principal/></D:prop></D:propfind>"#;
const HOME: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><C:calendar-home-set/></D:prop></D:propfind>"#;
const COLLECTIONS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/"><D:prop><D:resourcetype/><D:displayname/><D:current-user-privilege-set/><C:supported-calendar-component-set/><A:calendar-color/></D:prop></D:propfind>"#;

/// The account, as the user typed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub server: String,
    pub username: String,
    pub password: String,
}

/// Why the server couldn't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// What was typed isn't a web address.
    Address,
    /// No answer: the address is wrong, or the network is down.
    Unreachable,
    /// The server turned down the username and password.
    SignIn,
    /// The server answered, but not as a CalDAV server.
    NotCalDav,
    /// The server answered with this error status.
    Status(u16),
    /// The server's answer couldn't be read.
    Unreadable,
}

/// A calendar on the server that Ari can add to: one that takes events,
/// tasks or both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collection {
    pub url: String,
    pub name: String,
    /// ARGB, as skills take it.
    pub color: Option<i32>,
    pub events: bool,
    pub tasks: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Events,
    Tasks,
}

/// When a task is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// At this instant, in ms since the epoch.
    At(i64),
    /// All day on this date: year, month, day.
    On(i32, i32, i32),
}

/// An event, or a task by its due time, as skills read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub all_day: bool,
}

/// A connection to the account's server. Blocking: never use one on the
/// main loop, or on a thread inside the Tokio runtime.
pub struct Client {
    http: Http,
    account: Account,
}

impl Client {
    pub fn new(account: &Account) -> Result<Self, Error> {
        let http = Http::builder()
            .user_agent(concat!("Ari/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| {
                debug!(%error, "no HTTP client for CalDAV");
                Error::Unreachable
            })?;
        Ok(Self {
            http,
            account: account.clone(),
        })
    }

    /// The calendars and task lists the account can add to.
    pub fn discover(&self) -> Result<Vec<Collection>, Error> {
        let principal = self.principal()?;
        let (base, answer) = self.multistatus("PROPFIND", &principal, "0", HOME)?;
        let home = prop_href(&answer, CALDAV, "calendar-home-set").ok_or(Error::NotCalDav)?;
        let home = base.join(&home).map_err(|_| Error::Unreadable)?;
        let (base, listing) = self.multistatus("PROPFIND", &home, "1", COLLECTIONS)?;
        Ok(collections(&listing, &base))
    }

    /// The address of the user's principal, which says where their
    /// calendars are.
    fn principal(&self) -> Result<Url, Error> {
        for start in starts(&self.account.server)? {
            match self.multistatus("PROPFIND", &start, "0", PRINCIPAL) {
                Ok((base, answer)) => {
                    if let Some(href) = prop_href(&answer, DAV, "current-user-principal") {
                        return base.join(&href).map_err(|_| Error::Unreadable);
                    }
                }
                // Not here; perhaps the next.
                Err(Error::Status(_) | Error::Unreadable) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::NotCalDav)
    }

    /// Add `ics`, whose UID is `uid`, to the calendar at `collection`. Gives
    /// the new object's address.
    pub fn put(&self, collection: &str, uid: &str, ics: &str) -> Result<String, Error> {
        let url = inside(collection, &format!("{uid}.ics")).ok_or(Error::Address)?;
        let (url, response) = self.send(
            "PUT",
            &url,
            None,
            Some(("text/calendar; charset=utf-8", ics)),
            // Never over something already there.
            &[("If-None-Match", "*")],
        )?;
        match response.status() {
            status if status.is_success() => Ok(url.to_string()),
            status => Err(Error::Status(status.as_u16())),
        }
    }

    /// Remove the object at `href`. One already gone counts as removed.
    pub fn delete(&self, href: &str) -> Result<(), Error> {
        let url = Url::parse(href).map_err(|_| Error::Address)?;
        let (_, response) = self.send("DELETE", &url, None, None, &[])?;
        match response.status() {
            status if status.is_success() || status == StatusCode::NOT_FOUND => Ok(()),
            status => Err(Error::Status(status.as_u16())),
        }
    }

    /// The objects of `kind` in the calendar at `collection` that fall
    /// between `start_ms` and `end_ms`, as (address, iCalendar) pairs.
    /// Repeating events come back as each time they happen.
    pub fn query(
        &self,
        collection: &str,
        kind: Kind,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<(String, String)>, Error> {
        let url = Url::parse(collection).map_err(|_| Error::Address)?;
        let body = query_body(kind, start_ms, end_ms).ok_or(Error::Address)?;
        let (base, answer) = self.multistatus("REPORT", &url, "1", &body)?;
        Ok(calendar_data(&answer, &base))
    }

    fn multistatus(
        &self,
        method: &str,
        url: &Url,
        depth: &str,
        body: &str,
    ) -> Result<(Url, Node), Error> {
        let (url, response) = self.send(method, url, Some(depth), Some((XML, body)), &[])?;
        let status = response.status();
        if status != StatusCode::MULTI_STATUS {
            debug!(%url, %status, "no multistatus from the CalDAV server");
            return Err(Error::Status(status.as_u16()));
        }
        let text = response.text().map_err(|_| Error::Unreachable)?;
        let answer = parse(&text).ok_or(Error::Unreadable)?;
        Ok((url, answer))
    }

    /// Send a request and give the address that answered it. Redirects are
    /// followed here with the same method and body, where reqwest's own
    /// would turn a PROPFIND into a GET.
    fn send(
        &self,
        method: &str,
        url: &Url,
        depth: Option<&str>,
        body: Option<(&str, &str)>,
        headers: &[(&str, &str)],
    ) -> Result<(Url, Response), Error> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| Error::Address)?;
        let mut url = url.clone();
        for _ in 0..5 {
            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .basic_auth(&self.account.username, Some(&self.account.password));
            if let Some(depth) = depth {
                request = request.header("Depth", depth);
            }
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            if let Some((kind, body)) = body {
                request = request.header("Content-Type", kind).body(body.to_string());
            }
            let response = request.send().map_err(|error| {
                debug!(%error, %url, "CalDAV request failed");
                Error::Unreachable
            })?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED {
                return Err(Error::SignIn);
            }
            if !status.is_redirection() {
                return Ok((url, response));
            }
            let next = response
                .headers()
                .get("Location")
                .and_then(|location| location.to_str().ok())
                .and_then(|location| url.join(location).ok());
            match next {
                // The password never follows a redirect off HTTPS.
                Some(next) if url.scheme() != "https" || next.scheme() == "https" => url = next,
                _ => return Err(Error::Status(status.as_u16())),
            }
        }
        Err(Error::Unreachable)
    }
}

/// Where to look for the user's principal, from what they typed: the
/// address itself when it has a path, the well-known address CalDAV servers
/// point from, where Nextcloud keeps it, and the server's root.
fn starts(server: &str) -> Result<Vec<Url>, Error> {
    let server = server.trim();
    let typed = if server.contains("://") {
        server.to_string()
    } else {
        format!("https://{server}")
    };
    let url = Url::parse(&typed).map_err(|_| Error::Address)?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err(Error::Address);
    }
    let mut starts = Vec::new();
    if url.path() != "/" {
        starts.push(url.clone());
    }
    let nextcloud = inside(url.as_str(), "remote.php/dav/");
    for start in [
        url.join("/.well-known/caldav").ok(),
        nextcloud,
        url.join("/").ok(),
    ]
    .into_iter()
    .flatten()
    {
        if !starts.contains(&start) {
            starts.push(start);
        }
    }
    Ok(starts)
}

/// `name` inside the collection at `collection`, whether or not its address
/// ends in a slash.
fn inside(collection: &str, name: &str) -> Option<Url> {
    let mut url = Url::parse(collection).ok()?;
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    url.join(name).ok()
}

fn query_body(kind: Kind, start_ms: i64, end_ms: i64) -> Option<String> {
    let (start, end) = (utc(start_ms)?, utc(end_ms)?);
    let (component, data) = match kind {
        Kind::Events => (
            "VEVENT",
            format!(
                r#"<C:calendar-data><C:expand start="{start}" end="{end}"/></C:calendar-data>"#
            ),
        ),
        // Expanding drops tasks on SabreDAV, Nextcloud's server, so they come
        // as they are.
        Kind::Tasks => ("VTODO", "<C:calendar-data/>".to_string()),
    };
    Some(format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop>{data}</D:prop><C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="{component}"><C:time-range start="{start}" end="{end}"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#
    ))
}

/// A number for the object or calendar at `url`, the same every time, as
/// skills keep them in settings and to undo. Never 0, which a skill reads as
/// failure, and within 53 bits, so a double holds it exactly.
pub fn id(url: &str) -> u64 {
    let hash = Sha256::digest(url.as_bytes());
    let mut first = [0; 8];
    first.copy_from_slice(&hash[..8]);
    (u64::from_be_bytes(first) & ((1 << 53) - 1)).max(1)
}

// The server's XML.

/// An element of the server's answer, its name resolved to its namespace.
#[derive(Debug, Default)]
struct Node {
    ns: String,
    name: String,
    attributes: Vec<(String, String)>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, ns: &str, name: &str) -> Option<&Node> {
        self.children
            .iter()
            .find(|child| child.ns == ns && child.name == name)
    }

    fn each<'a, 'b>(
        &'a self,
        ns: &'b str,
        name: &'b str,
    ) -> impl Iterator<Item = &'a Node> + use<'a, 'b> {
        self.children
            .iter()
            .filter(move |child| child.ns == ns && child.name == name)
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn parse(xml: &str) -> Option<Node> {
    let mut reader = NsReader::from_str(xml);
    let mut open: Vec<Node> = Vec::new();
    loop {
        let (ns, event) = reader.read_resolved_event().ok()?;
        let closed = match event {
            Event::Start(start) => {
                open.push(element(&ns, &start));
                None
            }
            Event::Empty(start) => Some(element(&ns, &start)),
            Event::End(_) => Some(open.pop()?),
            // Text outside the root is only whitespace.
            Event::Text(text) => {
                if let Some(node) = open.last_mut() {
                    node.text.push_str(&text.decode().ok()?);
                }
                None
            }
            Event::CData(data) => {
                if let Some(node) = open.last_mut() {
                    node.text.push_str(&data.decode().ok()?);
                }
                None
            }
            Event::GeneralRef(reference) => {
                let text = if reference.is_char_ref() {
                    reference.resolve_char_ref().ok()?.map(String::from)
                } else {
                    quick_xml::escape::resolve_predefined_entity(&reference.decode().ok()?)
                        .map(String::from)
                };
                open.last_mut()?.text.push_str(&text?);
                None
            }
            Event::Eof => return None,
            _ => None,
        };
        if let Some(node) = closed {
            match open.last_mut() {
                Some(parent) => parent.children.push(node),
                None => return Some(node),
            }
        }
    }
}

fn element(ns: &ResolveResult, start: &BytesStart) -> Node {
    let ns = match ns {
        ResolveResult::Bound(ns) => String::from_utf8_lossy(ns.0).into_owned(),
        _ => String::new(),
    };
    let attributes = start
        .attributes()
        .flatten()
        .filter_map(|attribute| {
            let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;
            let key = String::from_utf8_lossy(attribute.key.local_name().as_ref()).into_owned();
            Some((key, value.into_owned()))
        })
        .collect();
    Node {
        ns,
        name: String::from_utf8_lossy(start.local_name().as_ref()).into_owned(),
        attributes,
        ..Node::default()
    }
}

/// The properties a response found, leaving out those it says it hasn't.
fn found(response: &Node) -> impl Iterator<Item = &Node> {
    response
        .each(DAV, "propstat")
        .filter(|propstat| {
            propstat.child(DAV, "status").is_none_or(|status| {
                status
                    .text
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|code| code.starts_with('2'))
            })
        })
        .filter_map(|propstat| propstat.child(DAV, "prop"))
}

/// The address in property `ns`:`name` of the answer's first response.
fn prop_href(answer: &Node, ns: &str, name: &str) -> Option<String> {
    answer
        .each(DAV, "response")
        .flat_map(found)
        .find_map(|prop| prop.child(ns, name)?.child(DAV, "href"))
        .map(|href| href.text.trim().to_string())
        .filter(|href| !href.is_empty())
}

/// The calendars in a listing of the calendar home that the user can add
/// events or tasks to.
fn collections(listing: &Node, base: &Url) -> Vec<Collection> {
    listing
        .each(DAV, "response")
        .filter_map(|response| {
            let url = base.join(response.child(DAV, "href")?.text.trim()).ok()?;
            let props: Vec<&Node> = found(response).collect();
            let prop = |ns: &str, name: &str| props.iter().find_map(|p| p.child(ns, name));
            prop(DAV, "resourcetype")?.child(CALDAV, "calendar")?;
            // Read-only, such as Nextcloud's birthdays or a calendar shared
            // to read.
            if let Some(privileges) = prop(DAV, "current-user-privilege-set") {
                let writable = privileges.each(DAV, "privilege").any(|privilege| {
                    ["write", "write-content", "bind", "all"]
                        .iter()
                        .any(|right| privilege.child(DAV, right).is_some())
                });
                if !writable {
                    return None;
                }
            }
            // A calendar that doesn't say takes both.
            let (events, tasks) = match prop(CALDAV, "supported-calendar-component-set") {
                Some(set) => {
                    let takes = |kind: &str| {
                        set.each(CALDAV, "comp").any(|comp| {
                            comp.attribute("name")
                                .is_some_and(|name| name.eq_ignore_ascii_case(kind))
                        })
                    };
                    (takes("VEVENT"), takes("VTODO"))
                }
                None => (true, true),
            };
            if !events && !tasks {
                return None;
            }
            let name = prop(DAV, "displayname")
                .map(|name| name.text.trim().to_string())
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    url.path_segments()?
                        .rev()
                        .find(|segment| !segment.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let color = prop(APPLE, "calendar-color").and_then(|color| argb(color.text.trim()));
            Some(Collection {
                url: url.to_string(),
                name,
                color,
                events,
                tasks,
            })
        })
        .collect()
}

/// `#RRGGBB` or `#RRGGBBAA` as ARGB.
fn argb(hex: &str) -> Option<i32> {
    let hex = hex.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let argb = match hex.len() {
        6 => 0xFF00_0000 | value,
        8 => (value >> 8) | ((value & 0xFF) << 24),
        _ => return None,
    };
    Some(argb.cast_signed())
}

/// The iCalendar of each object in a calendar query's answer, with its
/// address.
fn calendar_data(answer: &Node, base: &Url) -> Vec<(String, String)> {
    answer
        .each(DAV, "response")
        .filter_map(|response| {
            let href = base.join(response.child(DAV, "href")?.text.trim()).ok()?;
            let data = found(response).find_map(|prop| prop.child(CALDAV, "calendar-data"))?;
            Some((href.to_string(), data.text.clone()))
        })
        .collect()
}

// iCalendar.

/// An event from `start_ms`, `minutes` long, that alerts `alarm_minutes`
/// before it starts, or not at all for 0.
pub fn event(
    uid: &str,
    title: &str,
    start_ms: i64,
    minutes: u32,
    alarm_minutes: u32,
    now_ms: i64,
) -> Option<String> {
    let mut lines = vec![
        "BEGIN:VEVENT".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", utc(now_ms)?),
        format!("DTSTART:{}", utc(start_ms)?),
        format!("DTEND:{}", utc(start_ms + i64::from(minutes) * 60_000)?),
        format!("SUMMARY:{}", text(title)),
    ];
    if alarm_minutes > 0 {
        lines.extend([
            "BEGIN:VALARM".to_string(),
            "ACTION:DISPLAY".to_string(),
            format!("DESCRIPTION:{}", text(title)),
            format!("TRIGGER:-PT{alarm_minutes}M"),
            "END:VALARM".to_string(),
        ]);
    }
    lines.push("END:VEVENT".to_string());
    Some(calendar(&lines))
}

/// A task to do, due when `due` says, or whenever.
pub fn task(uid: &str, title: &str, due: Option<Due>, now_ms: i64) -> Option<String> {
    let now = utc(now_ms)?;
    let mut lines = vec![
        "BEGIN:VTODO".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{now}"),
        format!("CREATED:{now}"),
        format!("SUMMARY:{}", text(title)),
    ];
    match due {
        Some(Due::At(ms)) => lines.push(format!("DUE:{}", utc(ms)?)),
        Some(Due::On(year, month, day)) => {
            lines.push(format!("DUE;VALUE=DATE:{year:04}{month:02}{day:02}"));
        }
        None => {}
    }
    lines.push("STATUS:NEEDS-ACTION".to_string());
    lines.push("END:VTODO".to_string());
    Some(calendar(&lines))
}

fn calendar(component: &[String]) -> String {
    let mut out = String::new();
    for line in ["BEGIN:VCALENDAR", "VERSION:2.0", PRODID] {
        fold(line, &mut out);
    }
    for line in component {
        fold(line, &mut out);
    }
    fold("END:VCALENDAR", &mut out);
    out
}

/// `ms` since the epoch as an iCalendar UTC time.
fn utc(ms: i64) -> Option<String> {
    let at = Timestamp::from_second(ms.div_euclid(1000)).ok()?;
    Some(at.strftime("%Y%m%dT%H%M%SZ").to_string())
}

/// `value` as an iCalendar TEXT value.
fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Add `line` to `out`, folded at 75 octets, never inside a character.
fn fold(line: &str, out: &mut String) {
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// The events, or the open tasks, in `ics` that have a time.
pub fn entries(ics: &str, kind: Kind) -> Vec<Entry> {
    let wanted = match kind {
        Kind::Events => "VEVENT",
        Kind::Tasks => "VTODO",
    };
    let mut entries = Vec::new();
    let mut open: Vec<String> = Vec::new();
    let mut fields: Option<Fields> = None;
    for line in unfold(ics) {
        let Some((name, params, value)) = split(&line) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" => {
                open.push(value.trim().to_ascii_uppercase());
                if open.len() == 2 && open[1] == wanted {
                    fields = Some(Fields::default());
                }
            }
            "END" => {
                if open.len() == 2
                    && let Some(done) = fields.take()
                {
                    entries.extend(done.entry(kind));
                }
                open.pop();
            }
            // The component's own, not those of an alarm inside it.
            _ if open.len() == 2 => {
                if let Some(fields) = fields.as_mut() {
                    fields.set(&name, &params, value);
                }
            }
            _ => {}
        }
    }
    entries
}

#[derive(Default)]
struct Fields {
    summary: String,
    start: Option<(i64, bool)>,
    end: Option<i64>,
    due: Option<(i64, bool)>,
    duration: Option<i64>,
    status: String,
    completed: bool,
}

impl Fields {
    fn set(&mut self, name: &str, params: &[(String, String)], value: &str) {
        match name {
            "SUMMARY" => self.summary = unescape(value),
            "DTSTART" => self.start = time(value, params),
            "DTEND" => self.end = time(value, params).map(|(ms, _)| ms),
            "DUE" => self.due = time(value, params),
            "DURATION" => self.duration = duration_ms(value),
            "STATUS" => self.status = value.trim().to_ascii_uppercase(),
            "COMPLETED" => self.completed = true,
            _ => {}
        }
    }

    fn entry(self, kind: Kind) -> Option<Entry> {
        if self.status == "CANCELLED" {
            return None;
        }
        let (start_ms, end_ms, all_day) = match kind {
            Kind::Events => {
                let (start, all_day) = self.start?;
                let end = self
                    .end
                    .or(self.duration.map(|duration| start + duration))
                    .unwrap_or(if all_day { start + DAY_MS } else { start });
                (start, end, all_day)
            }
            Kind::Tasks => {
                if self.completed || self.status == "COMPLETED" {
                    return None;
                }
                let (due, all_day) = self.due?;
                (due, due, all_day)
            }
        };
        Some(Entry {
            title: self.summary,
            start_ms,
            end_ms,
            all_day,
        })
    }
}

/// The content lines of `ics`, with folded lines joined.
fn unfold(ics: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in ics.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        match (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ if !raw.is_empty() => lines.push(raw.to_string()),
            _ => {}
        }
    }
    lines
}

/// A content line's parameters: name, then value.
type Params = Vec<(String, String)>;

/// A content line's name, parameters and value.
fn split(line: &str) -> Option<(String, Params, &str)> {
    let mut quoted = false;
    let (colon, _) = line.char_indices().find(|&(_, c)| {
        if c == '"' {
            quoted = !quoted;
        }
        c == ':' && !quoted
    })?;
    let mut head = line[..colon].split(';');
    let name = head.next()?.trim().to_ascii_uppercase();
    let params = head
        .filter_map(|param| {
            let (key, value) = param.split_once('=')?;
            Some((
                key.to_ascii_uppercase(),
                value.trim_matches('"').to_string(),
            ))
        })
        .collect();
    Some((name, params, &line[colon + 1..]))
}

/// A DATE or DATE-TIME value in ms since the epoch, and whether it's a date.
/// A date is local midnight, as skills give and take all-day times; a time
/// with no zone is local too.
fn time(value: &str, params: &[(String, String)]) -> Option<(i64, bool)> {
    let value = value.trim();
    let number = |from: usize, to: usize| -> Option<i8> { value.get(from..to)?.parse().ok() };
    let year = value.get(0..4)?.parse().ok()?;
    let date = Date::new(year, number(4, 6)?, number(6, 8)?).ok()?;
    if value.len() == 8 {
        let midnight = date.to_zoned_datetime(TimeZone::system()).ok()?;
        return Some((midnight.timestamp().as_second() * 1000, true));
    }
    if value.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    let time = Time::new(number(9, 11)?, number(11, 13)?, number(13, 15)?, 0).ok()?;
    let zone = if value.ends_with('Z') {
        TimeZone::UTC
    } else {
        params
            .iter()
            .find(|(key, _)| key == "TZID")
            .and_then(|(_, id)| TimeZone::get(id).ok())
            .unwrap_or_else(TimeZone::system)
    };
    let at = date.to_datetime(time).to_zoned_datetime(zone).ok()?;
    Some((at.timestamp().as_second() * 1000, false))
}

/// A DURATION value in ms.
fn duration_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    let (sign, rest) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.trim_start_matches('+')),
    };
    let mut seconds = 0i64;
    let mut number = 0i64;
    let mut digits = false;
    for c in rest.strip_prefix('P')?.chars() {
        let unit = match c {
            '0'..='9' => {
                number = number
                    .saturating_mul(10)
                    .saturating_add(i64::from(c.to_digit(10)?));
                digits = true;
                continue;
            }
            'T' => continue,
            'W' => 7 * 86_400,
            'D' => 86_400,
            'H' => 3_600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        seconds = seconds.saturating_add(number.saturating_mul(unit));
        number = 0;
    }
    digits.then_some(sign * seconds.saturating_mul(1000))
}

/// An iCalendar TEXT value as plain text.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(escaped) => out.push(escaped),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Nextcloud answers for the principal, the calendar home and its
    /// listing, trimmed to what Ari asks for.
    const NEXTCLOUD_PRINCIPAL: &str = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns">
 <d:response>
  <d:href>/remote.php/dav/</d:href>
  <d:propstat>
   <d:prop>
    <d:current-user-principal>
     <d:href>/remote.php/dav/principals/users/keith/</d:href>
    </d:current-user-principal>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
</d:multistatus>"#;

    const NEXTCLOUD_LISTING: &str = r##"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:x1="http://apple.com/ns/ical/" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns">
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/</d:href>
  <d:propstat>
   <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/personal/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>
    <d:displayname>Personal</d:displayname>
    <d:current-user-privilege-set>
     <d:privilege><d:write/></d:privilege>
     <d:privilege><d:read/></d:privilege>
    </d:current-user-privilege-set>
    <cal:supported-calendar-component-set>
     <cal:comp name="VEVENT"/>
    </cal:supported-calendar-component-set>
    <x1:calendar-color>#0082C9</x1:calendar-color>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/tasks/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>
    <d:displayname>Shopping &amp; errands</d:displayname>
    <d:current-user-privilege-set>
     <d:privilege><d:all/></d:privilege>
    </d:current-user-privilege-set>
    <cal:supported-calendar-component-set>
     <cal:comp name="VTODO"/>
    </cal:supported-calendar-component-set>
    <x1:calendar-color>#C98879FF</x1:calendar-color>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/contact_birthdays/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>
    <d:displayname>Contact birthdays</d:displayname>
    <d:current-user-privilege-set>
     <d:privilege><d:read/></d:privilege>
    </d:current-user-privilege-set>
    <cal:supported-calendar-component-set><cal:comp name="VEVENT"/></cal:supported-calendar-component-set>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/inbox/</d:href>
  <d:propstat>
   <d:prop><d:resourcetype><d:collection/><cal:schedule-inbox/></d:resourcetype></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/work/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
  <d:propstat>
   <d:prop><d:displayname/><x1:calendar-color/></d:prop>
   <d:status>HTTP/1.1 404 Not Found</d:status>
  </d:propstat>
 </d:response>
</d:multistatus>"##;

    fn base() -> Url {
        Url::parse("https://cloud.example.com/remote.php/dav/calendars/keith/").unwrap()
    }

    #[test]
    fn the_principal_is_read_whatever_the_prefix() {
        let answer = parse(NEXTCLOUD_PRINCIPAL).unwrap();
        assert_eq!(
            prop_href(&answer, DAV, "current-user-principal").as_deref(),
            Some("/remote.php/dav/principals/users/keith/")
        );
        let unprefixed = r#"<multistatus xmlns="DAV:"><response><href>/</href><propstat><prop><current-user-principal><href>/p/me/</href></current-user-principal></prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
        assert_eq!(
            prop_href(&parse(unprefixed).unwrap(), DAV, "current-user-principal").as_deref(),
            Some("/p/me/")
        );
    }

    #[test]
    fn a_property_the_server_hasnt_got_is_not_read() {
        let answer = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/</D:href><D:propstat><D:prop><D:current-user-principal><D:href>/nope/</D:href></D:current-user-principal></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response></D:multistatus>"#;
        assert_eq!(
            prop_href(&parse(answer).unwrap(), DAV, "current-user-principal"),
            None
        );
    }

    #[test]
    fn the_listing_gives_the_calendars_and_task_lists_to_add_to() {
        let found = collections(&parse(NEXTCLOUD_LISTING).unwrap(), &base());
        assert_eq!(
            found,
            [
                Collection {
                    url: "https://cloud.example.com/remote.php/dav/calendars/keith/personal/"
                        .into(),
                    name: "Personal".into(),
                    color: Some(0xFF00_82C9_u32.cast_signed()),
                    events: true,
                    tasks: false,
                },
                Collection {
                    url: "https://cloud.example.com/remote.php/dav/calendars/keith/tasks/".into(),
                    name: "Shopping & errands".into(),
                    color: Some(0xFFC9_8879_u32.cast_signed()),
                    events: false,
                    tasks: true,
                },
                // No name, no colour and no component set: named from its
                // address, taking both.
                Collection {
                    url: "https://cloud.example.com/remote.php/dav/calendars/keith/work/".into(),
                    name: "work".into(),
                    color: None,
                    events: true,
                    tasks: true,
                },
            ]
        );
    }

    #[test]
    fn a_query_answer_gives_each_objects_address_and_icalendar() {
        let answer = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav">
 <d:response>
  <d:href>/remote.php/dav/calendars/keith/personal/abc.ics</d:href>
  <d:propstat>
   <d:prop><cal:calendar-data>BEGIN:VCALENDAR&#13;
SUMMARY:Fish &amp; chips&#13;
END:VCALENDAR</cal:calendar-data></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
</d:multistatus>"#;
        let data = calendar_data(&parse(answer).unwrap(), &base());
        assert_eq!(
            data,
            [(
                "https://cloud.example.com/remote.php/dav/calendars/keith/personal/abc.ics".into(),
                "BEGIN:VCALENDAR\r\nSUMMARY:Fish & chips\r\nEND:VCALENDAR".into()
            )]
        );
    }

    #[test]
    fn discovery_starts_from_what_was_typed() {
        let starts = |typed| -> Vec<String> {
            super::starts(typed)
                .unwrap()
                .iter()
                .map(Url::to_string)
                .collect()
        };
        assert_eq!(
            starts("cloud.example.com"),
            [
                "https://cloud.example.com/.well-known/caldav",
                "https://cloud.example.com/remote.php/dav/",
                "https://cloud.example.com/",
            ]
        );
        assert_eq!(
            starts("https://example.com/nextcloud"),
            [
                "https://example.com/nextcloud",
                "https://example.com/.well-known/caldav",
                "https://example.com/nextcloud/remote.php/dav/",
                "https://example.com/",
            ]
        );
        assert_eq!(super::starts("ftp://example.com"), Err(Error::Address));
        assert_eq!(super::starts("https://"), Err(Error::Address));
    }

    #[test]
    fn an_object_goes_inside_its_calendar_with_or_without_the_slash() {
        for collection in ["https://h/cal/personal/", "https://h/cal/personal"] {
            assert_eq!(
                inside(collection, "x.ics").unwrap().as_str(),
                "https://h/cal/personal/x.ics"
            );
        }
    }

    #[test]
    fn ids_are_stable_and_never_zero() {
        let url = "https://h/cal/personal/x.ics";
        assert_eq!(id(url), id(url));
        assert_ne!(id(url), id("https://h/cal/personal/y.ics"));
        assert!(id(url) > 0 && id(url) < 1 << 53);
    }

    // 2026-12-14 10:00 UTC.
    const TEN: i64 = 1_797_242_400_000;

    #[test]
    fn an_event_is_written_in_utc_with_its_alarm() {
        let ics = event("u1", "Call the dentist, then; the vet", TEN, 30, 5, TEN).unwrap();
        assert_eq!(
            ics,
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ari//Ari for Linux//EN\r\n\
             BEGIN:VEVENT\r\nUID:u1\r\nDTSTAMP:20261214T100000Z\r\n\
             DTSTART:20261214T100000Z\r\nDTEND:20261214T103000Z\r\n\
             SUMMARY:Call the dentist\\, then\\; the vet\r\n\
             BEGIN:VALARM\r\nACTION:DISPLAY\r\n\
             DESCRIPTION:Call the dentist\\, then\\; the vet\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        assert!(
            !event("u1", "x", TEN, 30, 0, TEN)
                .unwrap()
                .contains("VALARM")
        );
    }

    #[test]
    fn a_task_is_due_at_a_time_on_a_day_or_whenever() {
        let at = task("u2", "Call the dentist", Some(Due::At(TEN)), TEN).unwrap();
        assert!(at.contains("\r\nDUE:20261214T100000Z\r\n"));
        assert!(at.contains("\r\nSTATUS:NEEDS-ACTION\r\n"));
        let on = task("u2", "Bins", Some(Due::On(2026, 12, 14)), TEN).unwrap();
        assert!(on.contains("\r\nDUE;VALUE=DATE:20261214\r\n"));
        assert!(!task("u2", "Milk", None, TEN).unwrap().contains("DUE"));
    }

    #[test]
    fn long_lines_fold_between_characters() {
        let title = "é".repeat(60);
        let ics = task("u3", &title, None, TEN).unwrap();
        for line in ics.split("\r\n") {
            assert!(line.len() <= 75, "{line}");
        }
        let read: Vec<_> = unfold(&ics)
            .into_iter()
            .filter_map(|line| line.strip_prefix("SUMMARY:").map(str::to_string))
            .collect();
        assert_eq!(read, [title]);
    }

    #[test]
    fn events_are_read_in_utc_a_named_zone_or_all_day() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:America/New_York\r\nEND:VTIMEZONE\r\n\
                   BEGIN:VEVENT\r\nSUMMARY:Stand-up\r\nDTSTART:20261214T100000Z\r\n\
                   DURATION:PT15M\r\nBEGIN:VALARM\r\nSUMMARY:not this\r\nEND:VALARM\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nSUMMARY:Call\\, New York\r\n\
                   DTSTART;TZID=America/New_York:20261214T050000\r\n\
                   DTEND;TZID=America/New_York:20261214T060000\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nSUMMARY:Holiday\r\nDTSTART;VALUE=DATE:20261214\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nSUMMARY:Off\r\nSTATUS:CANCELLED\r\nDTSTART:20261214T100000Z\r\nEND:VEVENT\r\n\
                   BEGIN:VTODO\r\nSUMMARY:not an event\r\nDUE:20261214T100000Z\r\nEND:VTODO\r\n\
                   END:VCALENDAR\r\n";
        let midnight = jiff::civil::date(2026, 12, 14)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
            .timestamp()
            .as_millisecond();
        assert_eq!(
            entries(ics, Kind::Events),
            [
                Entry {
                    title: "Stand-up".into(),
                    start_ms: TEN,
                    end_ms: TEN + 15 * 60_000,
                    all_day: false,
                },
                Entry {
                    title: "Call, New York".into(),
                    start_ms: TEN,
                    end_ms: TEN + 3_600_000,
                    all_day: false,
                },
                Entry {
                    title: "Holiday".into(),
                    start_ms: midnight,
                    end_ms: midnight + DAY_MS,
                    all_day: true,
                },
            ]
        );
    }

    #[test]
    fn only_open_tasks_with_a_due_time_are_read() {
        let ics = "BEGIN:VCALENDAR\r\n\
                   BEGIN:VTODO\r\nSUMMARY:Call the\r\n  dentist\r\nDUE:20261214T100000Z\r\nEND:VTODO\r\n\
                   BEGIN:VTODO\r\nSUMMARY:Done\r\nDUE:20261214T100000Z\r\nSTATUS:COMPLETED\r\nEND:VTODO\r\n\
                   BEGIN:VTODO\r\nSUMMARY:Also done\r\nDUE:20261214T100000Z\r\nCOMPLETED:20261213T100000Z\r\nEND:VTODO\r\n\
                   BEGIN:VTODO\r\nSUMMARY:Whenever\r\nEND:VTODO\r\n\
                   END:VCALENDAR\r\n";
        assert_eq!(
            entries(ics, Kind::Tasks),
            [Entry {
                title: "Call the dentist".into(),
                start_ms: TEN,
                end_ms: TEN,
                all_day: false,
            }]
        );
    }

    #[test]
    fn durations_read_every_unit() {
        assert_eq!(duration_ms("PT1H30M"), Some(5_400_000));
        assert_eq!(duration_ms("P1DT2S"), Some(86_402_000));
        assert_eq!(duration_ms("P2W"), Some(14 * DAY_MS));
        assert_eq!(duration_ms("-PT5M"), Some(-300_000));
        assert_eq!(duration_ms("P"), None);
        assert_eq!(duration_ms("5M"), None);
    }

    #[test]
    fn text_round_trips() {
        let title = "a\\b; c, d\ne";
        assert_eq!(unescape(&text(title)), title);
    }
}
