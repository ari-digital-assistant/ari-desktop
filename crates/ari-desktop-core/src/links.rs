//! The web pages Ari opens for a search or a journey, from the search engine
//! and map the user picked in Settings.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

/// What a web address needs escaped in words put into it.
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// The search engines on offer: the `search-engine` setting's value, the
/// name shown for it, and its address with `{}` for the words.
pub const SEARCH_ENGINES: [(&str, &str, &str); 6] = [
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q={}"),
    ("google", "Google", "https://www.google.com/search?q={}"),
    ("bing", "Bing", "https://www.bing.com/search?q={}"),
    (
        "brave",
        "Brave Search",
        "https://search.brave.com/search?q={}",
    ),
    (
        "startpage",
        "Startpage",
        "https://www.startpage.com/do/search?q={}",
    ),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q={}"),
];

/// The maps on offer, as [`SEARCH_ENGINES`], with `{}` for the destination.
pub const MAPS: [(&str, &str, &str); 2] = [
    (
        "openstreetmap",
        "OpenStreetMap",
        "https://www.openstreetmap.org/directions?to={}",
    ),
    (
        "google",
        "Google Maps",
        "https://www.google.com/maps/dir/?api=1&destination={}",
    ),
];

/// How far either side of the user OpenStreetMap looks first for where
/// they're going, in km: wide enough to reach the nearest airport, close
/// enough to beat the rest of the world's.
const NEARBY_KM: f64 = 50.0;

fn escape(words: &str) -> String {
    utf8_percent_encode(words, ESCAPED).to_string()
}

/// The choice named `setting` from `choices`, or the first when the setting
/// names none of them.
fn choice<'a>(choices: &'a [(&str, &str, &str)], setting: &str) -> &'a (&'a str, &'a str, &'a str) {
    choices
        .iter()
        .find(|(value, _, _)| *value == setting)
        .unwrap_or(&choices[0])
}

/// The address for `words` on the choice named `setting` from `choices`, or
/// the first choice's when the setting names none of them.
pub fn link(choices: &[(&str, &str, &str)], setting: &str, words: &str) -> String {
    let (_, _, address) = choice(choices, setting);
    address.replace("{}", &escape(words))
}

/// The same maps showing a place rather than a route, for when the user
/// asked for their default maps app and nothing on the computer opens `geo:`
/// links.
const PLACES: [(&str, &str, &str); 2] = [
    (
        "openstreetmap",
        "OpenStreetMap",
        "https://www.openstreetmap.org/search?query={}",
    ),
    (
        "google",
        "Google Maps",
        "https://www.google.com/maps/search/?api=1&query={}",
    ),
];

/// Whether the map named `setting` needs to know where the user is. Google
/// Maps asks the browser; OpenStreetMap starts a route nowhere, and looks for
/// "the airport" around whatever its map last showed, which found one in
/// Finland.
pub fn wants_position(setting: &str) -> bool {
    choice(&MAPS, setting).0 == "openstreetmap"
}

/// OpenStreetMap's map opens on this box around `lat`, `lon`, and its
/// searches look inside it first. The edges go to two decimal places.
fn around(lat: f64, lon: f64) -> String {
    let lat_side = NEARBY_KM / 111.32;
    let lon_side = lat_side / lat.to_radians().cos().max(0.1);
    format!(
        "&minlon={:.2}&minlat={:.2}&maxlon={:.2}&maxlat={:.2}",
        (lon - lon_side).max(-180.0),
        (lat - lat_side).max(-90.0),
        (lon + lon_side).min(180.0),
        (lat + lat_side).min(90.0),
    )
}

/// The address for directions to `destination` on the map named `setting`,
/// from `here` (latitude, longitude) when the map needs it. The start goes to
/// three decimal places, about 100 m, which is finer than the fix.
pub fn directions(setting: &str, destination: &str, here: Option<(f64, f64)>) -> String {
    let address = link(&MAPS, setting, destination);
    match here.filter(|_| wants_position(setting)) {
        Some((lat, lon)) => format!("{address}&from={lat:.3},{lon:.3}{}", around(lat, lon)),
        None => address,
    }
}

/// The address showing `destination` on the map named `setting`, looking
/// around `here` first when the map needs it.
pub fn place(setting: &str, destination: &str, here: Option<(f64, f64)>) -> String {
    let address = link(&PLACES, setting, destination);
    match here.filter(|_| wants_position(setting)) {
        Some((lat, lon)) => format!("{address}{}", around(lat, lon)),
        None => address,
    }
}

/// `destination` as a `geo:` link, for whichever maps app the computer opens
/// them with: a search rather than a point, as Android sends it. KDE's
/// handlers turn `q` into a search on their map.
pub fn geo(destination: &str) -> String {
    format!("geo:0,0?q={}", escape(destination))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_goes_to_the_chosen_engine_with_its_words_escaped() {
        assert_eq!(
            link(&SEARCH_ENGINES, "google", "pecorino & figs"),
            "https://www.google.com/search?q=pecorino%20%26%20figs"
        );
        assert_eq!(
            link(&SEARCH_ENGINES, "duckduckgo", "caffè?"),
            "https://duckduckgo.com/?q=caff%C3%A8%3F"
        );
    }

    #[test]
    fn an_unknown_choice_falls_back_to_the_first() {
        assert_eq!(
            link(&SEARCH_ENGINES, "altavista", "cats"),
            "https://duckduckgo.com/?q=cats"
        );
        assert_eq!(
            link(&MAPS, "", "the airport"),
            "https://www.openstreetmap.org/directions?to=the%20airport"
        );
    }

    #[test]
    fn directions_go_to_the_chosen_map() {
        assert_eq!(
            link(&MAPS, "google", "valletta/waterfront"),
            "https://www.google.com/maps/dir/?api=1&destination=valletta%2Fwaterfront"
        );
    }

    #[test]
    fn openstreetmap_routes_from_the_user_and_looks_around_them_first() {
        assert!(wants_position("openstreetmap"));
        assert!(wants_position(""));
        assert_eq!(
            directions("openstreetmap", "the airport", Some((51.5072, -0.1276))),
            "https://www.openstreetmap.org/directions?to=the%20airport\
             &from=51.507,-0.128\
             &minlon=-0.85&minlat=51.06&maxlon=0.59&maxlat=51.96"
        );
    }

    #[test]
    fn without_a_position_openstreetmap_only_gets_the_destination() {
        assert_eq!(
            directions("openstreetmap", "the airport", None),
            "https://www.openstreetmap.org/directions?to=the%20airport"
        );
    }

    #[test]
    fn a_place_is_shown_around_the_user_on_openstreetmap_only() {
        let here = Some((51.5072, -0.1276));
        assert_eq!(
            place("openstreetmap", "the airport", here),
            "https://www.openstreetmap.org/search?query=the%20airport\
             &minlon=-0.85&minlat=51.06&maxlon=0.59&maxlat=51.96"
        );
        assert_eq!(
            place("google", "the airport", here),
            "https://www.google.com/maps/search/?api=1&query=the%20airport"
        );
    }

    #[test]
    fn the_default_maps_app_gets_a_geo_search() {
        assert_eq!(
            geo("Café Cordina, Valletta"),
            "geo:0,0?q=Caf%C3%A9%20Cordina%2C%20Valletta"
        );
    }

    #[test]
    fn google_maps_is_never_told_where_the_user_is() {
        assert!(!wants_position("google"));
        assert_eq!(
            directions("google", "the airport", Some((51.5072, -0.1276))),
            "https://www.google.com/maps/dir/?api=1&destination=the%20airport"
        );
    }
}
