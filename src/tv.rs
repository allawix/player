//! TV sources, downloaded into the database's shapes: IPTV lists (M3U) and Xtream Codes accounts
//! give categories and items, and both can name a TV guide in XMLTV format.

use crate::db::{self, Catalog, Category, Details, Kind, NewItem, Program, Source, SourceKind};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use serde_json::Value;
use std::collections::HashSet;
use std::error::Error;
use std::io::{BufRead, BufReader, Read};
use std::ops::Range;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// An IPTV list at a web address.
pub fn m3u_source(name: &str, url: &str) -> Source {
    let url = address(url);
    Source::new(name_or_host(name, &url), SourceKind::M3u, url, String::new(), String::new())
}

/// An Xtream Codes account.
pub fn xtream_source(name: &str, server: &str, username: &str, password: &str) -> Source {
    let server = address(server);
    let name = name_or_host(name, &server);
    Source::new(name, SourceKind::Xtream, server, username.trim().into(), password.trim().into())
}

/// The server and login in an Xtream panel's own M3U link, as in
/// `http://host:8080/get.php?username=me&password=secret&type=m3u_plus`, since the account's
/// API gives much more than the list: movies, series and the TV guide.
pub fn xtream_login(url: &str) -> Option<(String, String, String)> {
    let (path, query) = url.trim().split_once('?')?;
    let server = path.strip_suffix("/get.php").or_else(|| path.strip_suffix("/player_api.php"))?;
    let value = |key: &str| {
        let pair = query.split('&').find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='));
        pair.filter(|value| !value.is_empty()).map(str::to_string)
    };
    Some((server.to_string(), value("username")?, value("password")?))
}

/// A web address as typed, completed: `http://` if the scheme was left out, as panels' addresses
/// often are, and no slash at the end.
fn address(text: &str) -> String {
    let text = text.trim().trim_end_matches('/');
    match text.contains("://") {
        true => text.to_string(),
        false => format!("http://{text}"),
    }
}

/// The name given, or the server's host name if none was.
fn name_or_host(name: &str, address: &str) -> String {
    let host = address.split_once("://").map_or(address, |(_, rest)| rest).split(['/', ':', '?']).next();
    match name.trim() {
        "" => host.unwrap_or_default().to_string(),
        name => name.to_string(),
    }
}

/// What a source lists now. A playlist has nothing to download, since the user types its videos
/// in, and storing an empty catalog for it would remove them all.
pub fn catalog(source: &Source) -> Result<Catalog> {
    match source.kind {
        SourceKind::M3u => Ok(m3u(&read_to_string(&source.url)?)),
        SourceKind::Xtream => xtream(source),
        SourceKind::Playlist => Err("a playlist isn't downloaded".into()),
    }
}

/// An M3U list. Each `#EXTINF` line describes the URL after it: the name comes after the first
/// comma outside quotes, and the attributes before it give `tvg-id`, the channel's id in the TV
/// guide, and `group-title`, its category. The `#EXTM3U` header can give the guide's address.
fn m3u(text: &str) -> Catalog {
    let mut catalog = Catalog::default();
    let mut info = "";
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(header) = line.strip_prefix("#EXTM3U") {
            let guides = attribute(header, "url-tvg").or_else(|| attribute(header, "x-tvg-url"));
            catalog.guide = guides.and_then(|guides| guides.split(',').next().map(str::to_string));
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            info = rest;
        } else if !line.starts_with('#') {
            catalog.items.push(NewItem {
                kind: Kind::Live,
                key: line.to_string(),
                category: attribute(info, "group-title").unwrap_or_default(),
                title: extinf_title(info).unwrap_or(line).trim().to_string(),
                url: line.to_string(),
                epg_id: attribute(info, "tvg-id").unwrap_or_default(),
                logo: attribute(info, "tvg-logo").unwrap_or_default(),
                ..Default::default()
            });
            info = "";
        }
    }
    // The categories are the group titles, in the order they first appear.
    let mut seen = HashSet::new();
    catalog.categories = catalog
        .items
        .iter()
        .filter(|item| seen.insert(item.category.clone()))
        .map(|item| Category {
            kind: Kind::Live,
            key: item.category.clone(),
            name: match item.category.as_str() {
                "" => "Other".to_string(),
                name => name.to_string(),
            },
        })
        .collect();
    catalog
}

/// The value of `name="value"` in an `#EXTINF` or `#EXTM3U` line.
fn attribute(text: &str, name: &str) -> Option<String> {
    let start = text.find(&format!("{name}=\""))? + name.len() + 2;
    text[start..].split('"').next().map(str::to_string)
}

/// The name in an `#EXTINF` line: everything after the first comma outside quotes, since
/// attribute values can hold commas, as in `-1 group-title="News, Sports",Channel`.
fn extinf_title(info: &str) -> Option<&str> {
    let mut quoted = false;
    info.char_indices()
        .find(|&(_, c)| {
            quoted ^= c == '"';
            c == ',' && !quoted
        })
        .map(|(comma, _)| &info[comma + 1..])
}

/// An Xtream Codes account's live channels, movies and series, each with its categories.
fn xtream(source: &Source) -> Result<Catalog> {
    let mut catalog = Catalog::default();
    let lists = [
        (Kind::Live, "get_live_categories", "get_live_streams"),
        (Kind::Movie, "get_vod_categories", "get_vod_streams"),
        (Kind::Series, "get_series_categories", "get_series"),
    ];
    for (kind, categories, items) in lists {
        for category in array(&api(source, categories)?) {
            let (key, name) = (text(&category["category_id"]), text(&category["category_name"]));
            catalog.categories.push(Category { kind, key, name });
        }
        catalog.items.extend(array(&api(source, items)?).iter().map(|item| xtream_item(source, kind, item)));
    }
    catalog.guide = Some(format!("{}/xmltv.php?username={}&password={}", source.url, source.username, source.password));
    Ok(catalog)
}

fn xtream_item(source: &Source, kind: Kind, item: &Value) -> NewItem {
    // A series is opened to list its episodes, not played, so it has no URL.
    let (key, url) = match kind {
        Kind::Live => {
            let id = text(&item["stream_id"]);
            (id.clone(), stream(source, "live", &id, "ts"))
        }
        Kind::Movie => {
            let id = text(&item["stream_id"]);
            (id.clone(), stream(source, "movie", &id, &text(&item["container_extension"])))
        }
        _ => (text(&item["series_id"]), String::new()),
    };
    NewItem {
        kind,
        key,
        category: text(&item["category_id"]),
        title: text(&item["name"]),
        url,
        epg_id: text(&item["epg_channel_id"]),
        // Series have a cover where channels and movies have an icon.
        logo: text(&item["stream_icon"]) + &text(&item["cover"]),
        details: details(item),
        season: 0,
    }
}

/// The details in an Xtream movie, series or episode description. Panels name the date
/// differently, and send a rating of 0 for none.
fn details(info: &Value) -> Details {
    let dates = [&info["releaseDate"], &info["releasedate"], &info["year"]].map(text);
    let date = dates.into_iter().find(|date| !date.is_empty()).unwrap_or_default();
    let rating = text(&info["rating"]).parse::<f64>().ok().filter(|rating| *rating > 0.);
    Details {
        plot: text(&info["plot"]).trim().to_string(),
        year: date.chars().take(4).collect(),
        genre: text(&info["genre"]),
        rating: rating.map(|rating| format!("{rating:.1}")).unwrap_or_default(),
    }
}

/// A movie's details from its own page, which has more than the list of movies.
pub fn movie(source: &Source, key: &str) -> Result<Details> {
    Ok(details(&api(source, &format!("get_vod_info&vod_id={key}"))?["info"]))
}

/// A series' details and its episodes, from `get_series_info`, in order of season and episode.
pub fn series(source: &Source, series_key: &str) -> Result<(Details, Vec<NewItem>)> {
    let info = api(source, &format!("get_series_info&series_id={series_key}"))?;
    // The episodes come grouped by season, as in {"1": [...], "2": [...]}.
    let seasons = info["episodes"].as_object().into_iter().flatten();
    let mut episodes: Vec<(i64, NewItem)> = seasons
        .flat_map(|(season, list)| array(list).iter().map(move |episode| (season, episode)))
        .map(|(season, episode)| {
            let id = text(&episode["id"]);
            let url = stream(source, "series", &id, &text(&episode["container_extension"]));
            let number = text(&episode["episode_num"]).parse().unwrap_or(0);
            let (title, logo) = (text(&episode["title"]), text(&episode["info"]["movie_image"]));
            let season = season.parse().unwrap_or(0);
            let details = details(&episode["info"]);
            let item = NewItem { kind: Kind::Episode, key: id, title, url, logo, details, season, ..Default::default() };
            (number, item)
        })
        .collect();
    episodes.sort_by_key(|(number, episode)| (episode.season, *number));
    Ok((details(&info["info"]), episodes.into_iter().map(|(_, episode)| episode).collect()))
}

/// An Xtream account's state, as labels and values: whether it's active, when it expires, and
/// how many streams it can play at once.
pub fn account(source: &Source) -> Result<Vec<(&'static str, String)>> {
    let info: Value = serde_json::from_reader(open(&api_address(source))?)?;
    let user = &info["user_info"];
    let date = |value: &Value| text(value).parse().map_or("Never".to_string(), date);
    let trial = if text(&user["is_trial"]) == "1" { "Yes" } else { "No" };
    Ok(vec![
        ("Status", text(&user["status"])),
        ("Expires", date(&user["exp_date"])),
        ("Connections", format!("{} of {} in use", text(&user["active_cons"]), text(&user["max_connections"]))),
        ("Trial", trial.to_string()),
        ("Created", date(&user["created_at"])),
    ])
}

/// Calls an action of the account's `player_api.php` endpoint.
fn api(source: &Source, action: &str) -> Result<Value> {
    Ok(serde_json::from_reader(open(&format!("{}&action={action}", api_address(source)))?)?)
}

/// The account's `player_api.php` endpoint, which without an action describes the account.
fn api_address(source: &Source) -> String {
    format!("{}/player_api.php?username={}&password={}", source.url, source.username, source.password)
}

/// Where a stream plays from, as in `server/live/username/password/1234.ts`.
fn stream(source: &Source, path: &str, id: &str, extension: &str) -> String {
    format!("{}/{path}/{}/{}/{id}.{extension}", source.url, source.username, source.password)
}

/// A JSON array's elements, or none if the value isn't an array, as panels send for empty lists.
fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

/// A JSON value as text. Panels send ids as numbers or as strings, and leave fields out as null.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// What's on a channel now and next, from an Xtream account's `get_short_epg`. The panel sends
/// titles base64-encoded.
pub fn short_guide(source: &Source, key: &str, epg_id: &str) -> Result<Vec<Program>> {
    let guide = api(source, &format!("get_short_epg&stream_id={key}&limit=4"))?;
    let time = |value: &Value| text(value).parse().unwrap_or_default();
    let title = |value: &Value| STANDARD.decode(text(value)).ok().and_then(|title| String::from_utf8(title).ok());
    let programs = array(&guide["epg_listings"]).iter().map(|program| Program {
        epg_id: epg_id.to_string(),
        start: time(&program["start_timestamp"]),
        stop: time(&program["stop_timestamp"]),
        title: title(&program["title"]).unwrap_or_default(),
    });
    Ok(programs.collect())
}

/// The programs of an XMLTV guide that haven't ended and start within two days, read as the
/// file streams in, since guides can run to hundreds of megabytes.
pub fn guide(address: &str) -> Result<Vec<Program>> {
    const KEEP: i64 = 2 * 24 * 60 * 60;
    let now = db::now();
    let mut reader = Reader::from_reader(open(address)?);
    let mut buffer = Vec::new();
    let mut programs = Vec::new();
    // The channel and times of the program being read, and its title so far.
    let mut program = None;
    let mut title = String::new();
    let mut in_title = false;
    loop {
        match reader.read_event_into(&mut buffer)? {
            Event::Start(tag) if tag.name().as_ref() == "programme" => {
                program = program_times(&tag);
                title.clear();
            }
            // A program can have a title in several languages: keep the first.
            Event::Start(tag) if tag.name().as_ref() == "title" => in_title = title.is_empty(),
            Event::End(tag) if tag.name().as_ref() == "title" => in_title = false,
            // Text arrives in pieces, split wherever there's an escape like `&amp;`.
            Event::Text(text) if in_title => title.push_str(&text.xml10_content()),
            Event::GeneralRef(reference) if in_title => {
                let name = reference.xml10_content();
                let character = reference.resolve_char_ref()?.map(String::from);
                title.push_str(&character.or(resolve_predefined_entity(&name).map(str::to_string)).unwrap_or_default());
            }
            Event::End(tag) if tag.name().as_ref() == "programme" => {
                let current = program.take().filter(|&(_, start, stop)| stop > now && start < now + KEEP);
                if let Some((epg_id, start, stop)) = current {
                    programs.push(Program { epg_id, start, stop, title: title.trim().to_string() });
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(programs)
}

/// A `<programme>` tag's channel, start and stop, or `None` if it lacks one.
fn program_times(tag: &BytesStart) -> Option<(String, i64, i64)> {
    let value = |name: &str| {
        let attribute = tag.try_get_attribute(name).ok()??;
        Some(attribute.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned())
    };
    Some((value("channel")?, xmltv_time(&value("start")?)?, xmltv_time(&value("stop")?)?))
}

/// Seconds since 1970 for an XMLTV time like `20261211193000 +0330`.
fn xmltv_time(text: &str) -> Option<i64> {
    let number = |range: Range<usize>| text.get(range)?.parse::<i64>().ok();
    let days = days_since_1970(number(0..4)?, number(4..6)?, number(6..8)?);
    let time = number(8..10)? * 3600 + number(10..12)? * 60 + number(12..14)?;
    // The zone after the space, as in `+0330`. Without one, the time is UTC.
    let sign = if text.get(15..16) == Some("-") { -1 } else { 1 };
    let offset = number(16..18).zip(number(18..20)).map_or(0, |(hours, minutes)| sign * (hours * 3600 + minutes * 60));
    Some(days * 86400 + time - offset)
}

/// A date like `2027-03-01`, for seconds since 1970, by Howard Hinnant's `civil_from_days`.
pub fn date(seconds: i64) -> String {
    let days = seconds.div_euclid(86400) + 719468;
    let era = days.div_euclid(146097);
    let day_of_era = days - era * 146097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02}")
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's `days_from_civil` algorithm.
fn days_since_1970(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

fn open(address: &str) -> Result<Box<dyn BufRead + Send>> {
    Ok(Box::new(BufReader::new(ureq::get(address).call()?.into_body().into_reader())))
}

fn read_to_string(address: &str) -> Result<String> {
    let mut text = String::new();
    open(address)?.read_to_string(&mut text)?;
    Ok(text)
}
