//! The player's data, in one SQLite file: sources, their categories and items, the TV guide,
//! favorites and watch history.

use rusqlite::{Connection, Params, Row, TransactionBehavior, params};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
-- With WAL, a commit needn't wait for the disk: the database stays whole, and big lists are
-- stored in many commits.
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

-- Where items come from: a playlist of URLs the user typed, an IPTV list (M3U), or an Xtream
-- Codes account. `guide` is the address of the source's TV guide, once its catalog names one.
CREATE TABLE IF NOT EXISTS sources (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    url TEXT NOT NULL,
    username TEXT NOT NULL,
    password TEXT NOT NULL,
    guide TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS categories (
    source_id INTEGER NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (source_id, kind, key)
);

-- Anything a source has: a video, a live channel, a movie, a series, or one of its episodes.
-- `key` is what the source calls it (its id, or else its URL), so a refresh updates the same
-- row, and favorites and history that point at it survive. `generation` counts refreshes, so
-- rows the source stopped listing can be told apart and removed.
CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    category TEXT NOT NULL,
    series_id INTEGER REFERENCES items (id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    epg_id TEXT NOT NULL,
    search TEXT NOT NULL,
    position INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    UNIQUE (source_id, kind, key)
);
CREATE INDEX IF NOT EXISTS items_by_category ON items (source_id, kind, category, position);
CREATE INDEX IF NOT EXISTS items_by_series ON items (series_id, position);

-- The TV guide: what's on each channel and when, in seconds since 1970.
CREATE TABLE IF NOT EXISTS programs (
    source_id INTEGER NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    epg_id TEXT NOT NULL,
    start INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    title TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS programs_by_channel ON programs (source_id, epg_id, stop);

CREATE TABLE IF NOT EXISTS favorites (
    item_id INTEGER PRIMARY KEY REFERENCES items (id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS history (
    item_id INTEGER PRIMARY KEY REFERENCES items (id) ON DELETE CASCADE,
    watched INTEGER NOT NULL
);
";

/// Changes to the schema since its first version, each applied once, in order. SQLite's
/// `user_version` counts how many a database has had.
const MIGRATIONS: &[&str] = &[
    "ALTER TABLE items ADD COLUMN logo TEXT NOT NULL DEFAULT ''",
    "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    // Movies' and series' details, episodes' seasons, when sources were last downloaded, and
    // where each video was left.
    "ALTER TABLE items ADD COLUMN plot TEXT NOT NULL DEFAULT '';
     ALTER TABLE items ADD COLUMN year TEXT NOT NULL DEFAULT '';
     ALTER TABLE items ADD COLUMN genre TEXT NOT NULL DEFAULT '';
     ALTER TABLE items ADD COLUMN rating TEXT NOT NULL DEFAULT '';
     ALTER TABLE items ADD COLUMN season INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE sources ADD COLUMN updated INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE sources ADD COLUMN guide_updated INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE history ADD COLUMN position REAL NOT NULL DEFAULT 0;
     ALTER TABLE history ADD COLUMN duration REAL NOT NULL DEFAULT 0;",
    // Sources' names needn't differ. SQLite drops a constraint only by copying the table, with
    // foreign keys off so that dropping the old one keeps what refers to it.
    "PRAGMA foreign_keys = OFF;
     BEGIN;
     CREATE TABLE new_sources (
         id INTEGER PRIMARY KEY,
         name TEXT NOT NULL,
         kind TEXT NOT NULL,
         url TEXT NOT NULL,
         username TEXT NOT NULL,
         password TEXT NOT NULL,
         guide TEXT NOT NULL DEFAULT '',
         updated INTEGER NOT NULL DEFAULT 0,
         guide_updated INTEGER NOT NULL DEFAULT 0
     );
     INSERT INTO new_sources SELECT id, name, kind, url, username, password, guide, updated, guide_updated FROM sources;
     DROP TABLE sources;
     ALTER TABLE new_sources RENAME TO sources;
     COMMIT;
     PRAGMA foreign_keys = ON;",
    // The audio and subtitle track chosen for each item, as mpv's `aid` and `sid`.
    "ALTER TABLE items ADD COLUMN aid TEXT NOT NULL DEFAULT 'auto';
     ALTER TABLE items ADD COLUMN sid TEXT NOT NULL DEFAULT 'auto';",
    // Audio and subtitle files added to items, with the mpv command that adds each:
    // `audio-add` or `sub-add`.
    "CREATE TABLE track_files (
         item_id INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
         command TEXT NOT NULL,
         path TEXT NOT NULL,
         PRIMARY KEY (item_id, path)
     );",
];

const UPSERT_ITEM: &str = "
INSERT INTO items (source_id, kind, key, category, series_id, title, url, epg_id, search, position, generation, logo,
    plot, year, genre, rating, season)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
ON CONFLICT (source_id, kind, key) DO UPDATE SET
    category = excluded.category, series_id = excluded.series_id, title = excluded.title,
    url = excluded.url, epg_id = excluded.epg_id, search = excluded.search,
    position = excluded.position, generation = excluded.generation, logo = excluded.logo,
    season = excluded.season,
    -- Lists give fewer details than an item's own page, so what's missing keeps what was there.
    plot = coalesce(nullif(excluded.plot, ''), plot), year = coalesce(nullif(excluded.year, ''), year),
    genre = coalesce(nullif(excluded.genre, ''), genre), rating = coalesce(nullif(excluded.rating, ''), rating)
";

/// The columns `item` reads, in its order.
const ITEM: &str = "items.id, items.source_id, items.kind, items.key, items.title, items.url, items.epg_id,
    items.logo, items.id IN (SELECT item_id FROM favorites), items.plot, items.year, items.genre, items.rating,
    items.season, coalesce((SELECT position FROM history WHERE item_id = items.id), 0),
    coalesce((SELECT duration FROM history WHERE item_id = items.id), 0)";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Playlist,
    M3u,
    Xtream,
}

impl SourceKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Playlist => "playlist",
            Self::M3u => "m3u",
            Self::Xtream => "xtream",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "m3u" => Self::M3u,
            "xtream" => Self::Xtream,
            _ => Self::Playlist,
        }
    }

    /// The kinds of item the source has, each shown under its own tab.
    pub fn kinds(self) -> &'static [Kind] {
        match self {
            Self::Playlist => &[Kind::Video],
            Self::M3u => &[Kind::Live],
            Self::Xtream => &[Kind::Live, Kind::Movie, Kind::Series],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Video,
    Live,
    Movie,
    Series,
    Episode,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Live => "live",
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Episode => "episode",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "live" => Self::Live,
            "movie" => Self::Movie,
            "series" => Self::Series,
            "episode" => Self::Episode,
            _ => Self::Video,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Videos",
            Self::Live => "Live",
            Self::Movie => "Movies",
            Self::Series => "Series",
            Self::Episode => "Episodes",
        }
    }
}

#[derive(Clone)]
pub struct Source {
    pub id: i64,
    pub name: String,
    pub kind: SourceKind,
    /// A playlist's is empty, an M3U source's is its list's address, an Xtream source's its server.
    pub url: String,
    pub username: String,
    pub password: String,
    pub guide: String,
    /// When its list and its TV guide were last downloaded, in seconds since 1970, or 0 if never.
    pub updated: i64,
    pub guide_updated: i64,
}

impl Source {
    /// A source not stored yet, so without an id.
    pub fn new(name: String, kind: SourceKind, url: String, username: String, password: String) -> Self {
        Self { id: 0, name, kind, url, username, password, guide: String::new(), updated: 0, guide_updated: 0 }
    }
}

/// What a movie or series is about, as its source describes it. Any part can be empty.
#[derive(Clone, Default, PartialEq)]
pub struct Details {
    pub plot: String,
    pub year: String,
    pub genre: String,
    pub rating: String,
}

#[derive(Clone, PartialEq)]
pub struct Item {
    pub id: i64,
    pub source_id: i64,
    pub kind: Kind,
    pub key: String,
    pub title: String,
    pub url: String,
    pub epg_id: String,
    /// The address of its picture: a channel's logo, a movie's poster. Empty if it has none.
    pub logo: String,
    pub favorite: bool,
    pub details: Details,
    /// An episode's season.
    pub season: i64,
    /// Where it was left and how long it is, in seconds, or 0 if it hasn't been watched.
    pub position: f64,
    pub duration: f64,
}

impl Item {
    /// How much of it was watched, from 0 to 1, while it's started and not finished.
    pub fn progress(&self) -> Option<f64> {
        Some(self.position / self.duration).filter(|progress| (0.01..0.95).contains(progress))
    }
}

/// What a source lists, as downloaded.
#[derive(Default)]
pub struct Catalog {
    pub categories: Vec<Category>,
    pub items: Vec<NewItem>,
    pub guide: Option<String>,
}

pub struct Category {
    pub kind: Kind,
    pub key: String,
    pub name: String,
}

#[derive(Default)]
pub struct NewItem {
    pub kind: Kind,
    pub key: String,
    pub category: String,
    pub title: String,
    pub url: String,
    pub epg_id: String,
    pub logo: String,
    pub details: Details,
    pub season: i64,
}

#[derive(Clone)]
pub struct Program {
    pub epg_id: String,
    pub start: i64,
    pub stop: i64,
    pub title: String,
}

pub struct Db(Connection);

/// A write for the writer thread to make.
type Write = Box<dyn FnOnce(&mut Db) + Send>;

/// The thread that makes the downloads' writes, one at a time on a connection of its own, so
/// downloads that finish together never write at once.
static WRITER: LazyLock<Sender<Write>> = LazyLock::new(|| {
    let (sender, receiver) = mpsc::channel::<Write>();
    std::thread::spawn(move || {
        let mut db = Db::open();
        for write in receiver {
            write(&mut db);
        }
    });
    sender
});

/// How many rows a big write stores in each of its transactions. The window's own writes wait for
/// the transaction under way, so each is kept short.
const CHUNK: usize = 1000;

/// Makes a write on the writer thread, after the ones before it, and returns its result.
/// Downloads call it from the background, once they have what to store.
pub fn write<T: Send + 'static>(write: impl FnOnce(&mut Db) -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    WRITER.send(Box::new(move |db| sender.send(write(db)).unwrap())).unwrap();
    receiver.recv().unwrap()
}

impl Db {
    /// Opens the database, making it on first use. Each thread that writes opens its own.
    pub fn open() -> Self {
        std::fs::create_dir_all(folder()).unwrap();
        let connection = Connection::open(folder().join("player.db")).unwrap();
        // The writer thread can hold the database a moment while it stores a list: wait for it.
        connection.busy_timeout(Duration::from_secs(10)).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        let applied: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        for (version, migration) in MIGRATIONS.iter().enumerate().skip(applied as usize) {
            connection.execute_batch(migration).unwrap();
            connection.pragma_update(None, "user_version", version as i64 + 1).unwrap();
        }
        Self(connection)
    }

    pub fn sources(&self) -> Vec<Source> {
        let mut statement = self
            .0
            .prepare_cached(
                "SELECT id, name, kind, url, username, password, guide, updated, guide_updated FROM sources ORDER BY name",
            )
            .unwrap();
        let sources = statement.query_map([], |row| {
            Ok(Source {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: SourceKind::parse(&row.get::<_, String>(2)?),
                url: row.get(3)?,
                username: row.get(4)?,
                password: row.get(5)?,
                guide: row.get(6)?,
                updated: row.get(7)?,
                guide_updated: row.get(8)?,
            })
        });
        sources.unwrap().map(Result::unwrap).collect()
    }

    /// Stores a new source, one without an id, or replaces a stored one's details, and returns its id.
    pub fn save_source(&self, source: &Source) -> rusqlite::Result<i64> {
        let details = params![source.id, source.name, source.kind.as_str(), source.url, source.username, source.password];
        match source.id {
            0 => self.0.query_row(
                "INSERT INTO sources (name, kind, url, username, password) VALUES (?2, ?3, ?4, ?5, ?6) RETURNING id",
                details,
                |row| row.get(0),
            ),
            id => self
                .0
                .execute("UPDATE sources SET name = ?2, kind = ?3, url = ?4, username = ?5, password = ?6 WHERE id = ?1", details)
                .map(|_| id),
        }
    }

    /// Removes a source, and with it everything it had: categories, items, guide, favorites, history.
    pub fn remove_source(&self, id: i64) {
        self.0.execute("DELETE FROM sources WHERE id = ?1", [id]).unwrap();
    }

    /// Starts a transaction that writes. It takes the write lock at once, so if the player's
    /// window is writing, it waits for it instead of failing.
    fn write(&mut self) -> rusqlite::Result<rusqlite::Transaction<'_>> {
        self.0.transaction_with_behavior(TransactionBehavior::Immediate)
    }

    /// Stores many rows through `sql`, `CHUNK` rows to a transaction. `store` gets each row with
    /// its place among them.
    fn store_rows<T>(
        &mut self,
        sql: &str,
        rows: &[T],
        mut store: impl FnMut(&mut rusqlite::CachedStatement, usize, &T) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        for (chunk, rows) in rows.chunks(CHUNK).enumerate() {
            let transaction = self.write()?;
            {
                let mut statement = transaction.prepare_cached(sql)?;
                for (index, row) in rows.iter().enumerate() {
                    store(&mut statement, chunk * CHUNK + index, row)?;
                }
            }
            transaction.commit()?;
        }
        Ok(())
    }

    /// Replaces a source's categories and items with what it lists now. Items it still lists keep
    /// their rows. Episodes stay too: they're listed when their series is opened, not here.
    /// Items are stored a chunk at a time, and those it no longer lists go last.
    pub fn store_catalog(&mut self, source_id: i64, catalog: &Catalog) -> rusqlite::Result<()> {
        let generation: i64 = self
            .0
            .query_row("SELECT coalesce(max(generation), 0) + 1 FROM items WHERE source_id = ?1", [source_id], |row| {
                row.get(0)
            })?;
        let transaction = self.write()?;
        transaction.execute("DELETE FROM categories WHERE source_id = ?1", [source_id])?;
        {
            let mut category = transaction
                .prepare_cached("INSERT OR REPLACE INTO categories (source_id, kind, key, name) VALUES (?1, ?2, ?3, ?4)")?;
            for c in &catalog.categories {
                category.execute(params![source_id, c.kind.as_str(), c.key, c.name])?;
            }
        }
        transaction.commit()?;
        self.store_rows(UPSERT_ITEM, &catalog.items, |statement, position, item| {
            upsert(statement, source_id, item, None, position, generation)
        })?;
        self.0.execute(
            "DELETE FROM items WHERE source_id = ?1 AND kind != 'episode' AND generation < ?2",
            params![source_id, generation],
        )?;
        self.0.execute(
            "UPDATE sources SET guide = ?2, updated = ?3 WHERE id = ?1",
            params![source_id, catalog.guide.as_deref().unwrap_or(""), now()],
        )?;
        Ok(())
    }

    /// Stores a series' details, and its episodes in the order given.
    pub fn store_series(&mut self, source_id: i64, series_id: i64, details: &Details, episodes: &[NewItem]) -> rusqlite::Result<()> {
        let transaction = self.write()?;
        {
            let mut item = transaction.prepare_cached(UPSERT_ITEM)?;
            for (position, episode) in episodes.iter().enumerate() {
                upsert(&mut item, source_id, episode, Some(series_id), position, 0)?;
            }
        }
        transaction.commit()?;
        self.store_details(series_id, details)
    }

    /// Stores what an item's own page says about it, keeping what it leaves out.
    pub fn store_details(&self, item_id: i64, details: &Details) -> rusqlite::Result<()> {
        self.0
            .execute(
                "UPDATE items SET plot = coalesce(nullif(?2, ''), plot), year = coalesce(nullif(?3, ''), year),
                     genre = coalesce(nullif(?4, ''), genre), rating = coalesce(nullif(?5, ''), rating)
                 WHERE id = ?1",
                params![item_id, details.plot, details.year, details.genre, details.rating],
            )?;
        Ok(())
    }

    /// Replaces a source's TV guide, removing the old programs and storing the new ones a chunk
    /// at a time. A channel first drawn meanwhile shows what's stored so far.
    pub fn store_guide(&mut self, source_id: i64, programs: &[Program]) -> rusqlite::Result<()> {
        let remove = format!("DELETE FROM programs WHERE rowid IN (SELECT rowid FROM programs WHERE source_id = ?1 LIMIT {CHUNK})");
        while self.0.execute(&remove, [source_id])? > 0 {}
        let insert = "INSERT INTO programs (source_id, epg_id, start, stop, title) VALUES (?1, ?2, ?3, ?4, ?5)";
        self.store_rows(insert, programs, |statement, _, p| {
            statement.execute(params![source_id, p.epg_id, p.start, p.stop, p.title]).map(drop)
        })?;
        self.0.execute("UPDATE sources SET guide_updated = ?2 WHERE id = ?1", params![source_id, now()])?;
        Ok(())
    }

    /// Replaces what a source's TV guide has for one of its channels.
    pub fn store_channel_guide(&mut self, source_id: i64, epg_id: &str, programs: &[Program]) -> rusqlite::Result<()> {
        let transaction = self.write()?;
        transaction.execute("DELETE FROM programs WHERE source_id = ?1 AND epg_id = ?2", params![source_id, epg_id])?;
        {
            let mut program = transaction
                .prepare_cached("INSERT INTO programs (source_id, epg_id, start, stop, title) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for p in programs {
                program.execute(params![source_id, p.epg_id, p.start, p.stop, p.title])?;
            }
        }
        transaction.commit()
    }

    /// Adds a URL to the end of a playlist, titled by the URL until its stream reports a title.
    pub fn add_video(&self, source_id: i64, url: &str) {
        let position: i64 = self
            .0
            .query_row("SELECT coalesce(max(position), -1) + 1 FROM items WHERE source_id = ?1", [source_id], |row| {
                row.get(0)
            })
            .unwrap();
        let video = NewItem { key: url.into(), title: url.into(), url: url.into(), ..Default::default() };
        upsert(&mut self.0.prepare_cached(UPSERT_ITEM).unwrap(), source_id, &video, None, position as usize, 0).unwrap();
    }

    /// Gives a playlist video still titled by its URL the title its stream reported.
    pub fn learn_title(&self, url: &str, title: &str) {
        self.0
            .execute(
                "UPDATE items SET title = ?2, search = ?3 WHERE kind = 'video' AND url = ?1 AND title = url",
                params![url, title, normalize(title)],
            )
            .unwrap();
    }

    /// The audio and subtitle track chosen for an item, as mpv's `aid` and `sid`: "auto", the
    /// default, lets mpv choose.
    pub fn tracks(&self, item_id: i64) -> [String; 2] {
        self.0
            .query_row("SELECT aid, sid FROM items WHERE id = ?1", [item_id], |row| Ok([row.get(0)?, row.get(1)?]))
            .unwrap()
    }

    /// Keeps the track chosen for an item: `property` is "aid" or "sid", `track` mpv's value for it.
    pub fn set_track(&self, item_id: i64, property: &str, track: &str) {
        self.0.execute(&format!("UPDATE items SET {property} = ?2 WHERE id = ?1"), params![item_id, track]).unwrap();
    }

    /// The files added to an item as tracks, in the order they were added: each one's mpv
    /// command, `audio-add` or `sub-add`, and path.
    pub fn track_files(&self, item_id: i64) -> Vec<(String, String)> {
        let mut statement =
            self.0.prepare_cached("SELECT command, path FROM track_files WHERE item_id = ?1 ORDER BY rowid").unwrap();
        let files = statement.query_map([item_id], |row| Ok((row.get(0)?, row.get(1)?)));
        files.unwrap().map(Result::unwrap).collect()
    }

    pub fn add_track_file(&self, item_id: i64, command: &str, path: &str) {
        self.0
            .execute(
                "INSERT OR IGNORE INTO track_files (item_id, command, path) VALUES (?1, ?2, ?3)",
                params![item_id, command, path],
            )
            .unwrap();
    }

    pub fn remove_item(&self, id: i64) {
        self.0.execute("DELETE FROM items WHERE id = ?1", [id]).unwrap();
    }

    /// A source's categories of items of one kind, as keys and names, in the source's order.
    pub fn categories(&self, source_id: i64, kind: Kind) -> Vec<(String, String)> {
        let mut statement = self
            .0
            .prepare_cached("SELECT key, name FROM categories WHERE source_id = ?1 AND kind = ?2 ORDER BY rowid")
            .unwrap();
        let categories = statement.query_map(params![source_id, kind.as_str()], |row| Ok((row.get(0)?, row.get(1)?)));
        categories.unwrap().map(Result::unwrap).collect()
    }

    /// A source's items that match `query`: of one kind, narrowed to a category if one is given,
    /// or a series' episodes of one season if a series is.
    pub fn items(&self, source_id: i64, kind: Kind, category: Option<&str>, series: Option<(i64, i64)>, query: &str) -> Vec<Item> {
        // Episodes belong to their series, not to the category it's in.
        let (kind, category) = series.map_or((kind, category), |_| (Kind::Episode, None));
        let (series, season) = series.unzip();
        self.select(
            &format!(
                "SELECT {ITEM} FROM items
                 WHERE source_id = ?1 AND kind = ?2 AND (?3 IS NULL OR category = ?3)
                     AND (?4 IS NULL OR (series_id = ?4 AND season = ?5)) AND search LIKE ?6
                 ORDER BY position"
            ),
            params![source_id, kind.as_str(), category, series, season, like(query)],
        )
    }

    /// A series' seasons, in order.
    pub fn seasons(&self, series_id: i64) -> Vec<i64> {
        let mut statement =
            self.0.prepare_cached("SELECT DISTINCT season FROM items WHERE series_id = ?1 ORDER BY season").unwrap();
        statement.query_map([series_id], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    }

    pub fn item(&self, id: i64) -> Option<Item> {
        self.select(&format!("SELECT {ITEM} FROM items WHERE id = ?1"), [id]).pop()
    }

    /// The item that plays from an address, such as the one mpv moved on to in its queue.
    /// The item at an address. A series has none, so an empty address is no item's.
    pub fn item_by_url(&self, url: &str) -> Option<Item> {
        self.select(&format!("SELECT {ITEM} FROM items WHERE url = ?1 AND url != '' LIMIT 1"), [url]).pop()
    }

    pub fn favorites(&self, query: &str) -> Vec<Item> {
        self.select(
            &format!(
                "SELECT {ITEM} FROM items JOIN favorites ON favorites.item_id = items.id
                 WHERE search LIKE ?1 ORDER BY items.title"
            ),
            [like(query)],
        )
    }

    /// The last hundred items watched, latest first.
    pub fn recent(&self, query: &str) -> Vec<Item> {
        self.select(
            &format!(
                "SELECT {ITEM} FROM items JOIN history ON history.item_id = items.id
                 WHERE search LIKE ?1 ORDER BY history.watched DESC LIMIT 100"
            ),
            [like(query)],
        )
    }

    pub fn toggle_favorite(&self, item_id: i64) {
        let removed = self.0.execute("DELETE FROM favorites WHERE item_id = ?1", [item_id]).unwrap();
        if removed == 0 {
            self.0.execute("INSERT INTO favorites (item_id) VALUES (?1)", [item_id]).unwrap();
        }
    }

    /// A setting's value, or empty while it's left at its default.
    pub fn setting(&self, key: &str) -> String {
        let query = "SELECT value FROM settings WHERE key = ?1";
        self.0.query_row(query, [key], |row| row.get(0)).unwrap_or_default()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        self.0
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .unwrap();
    }

    /// Remembers where a video was left, to resume it there and show how much is watched.
    pub fn save_progress(&self, item_id: i64, position: f64, duration: f64) {
        self.0
            .execute("UPDATE history SET position = ?2, duration = ?3 WHERE item_id = ?1", params![item_id, position, duration])
            .unwrap();
    }

    pub fn watched(&self, item_id: i64) {
        self.0
            .execute(
                "INSERT INTO history (item_id, watched) VALUES (?1, ?2)
                 ON CONFLICT (item_id) DO UPDATE SET watched = excluded.watched",
                params![item_id, now()],
            )
            .unwrap();
    }

    /// What's on a channel now and next, from its source's TV guide: the programs that haven't
    /// ended, up to two.
    pub fn now_next(&self, source_id: i64, epg_id: &str) -> Vec<Program> {
        let mut statement = self
            .0
            .prepare_cached(
                "SELECT epg_id, start, stop, title FROM programs
                 WHERE source_id = ?1 AND epg_id = ?2 AND stop > ?3 ORDER BY start LIMIT 2",
            )
            .unwrap();
        let programs = statement.query_map(params![source_id, epg_id, now()], |row| {
            Ok(Program { epg_id: row.get(0)?, start: row.get(1)?, stop: row.get(2)?, title: row.get(3)? })
        });
        programs.unwrap().map(Result::unwrap).collect()
    }

    fn select(&self, sql: &str, params: impl Params) -> Vec<Item> {
        let mut statement = self.0.prepare_cached(sql).unwrap();
        statement.query_map(params, item).unwrap().map(Result::unwrap).collect()
    }
}

fn item(row: &Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        source_id: row.get(1)?,
        kind: Kind::parse(&row.get::<_, String>(2)?),
        key: row.get(3)?,
        title: row.get(4)?,
        url: row.get(5)?,
        epg_id: row.get(6)?,
        logo: row.get(7)?,
        favorite: row.get(8)?,
        details: Details { plot: row.get(9)?, year: row.get(10)?, genre: row.get(11)?, rating: row.get(12)? },
        season: row.get(13)?,
        position: row.get(14)?,
        duration: row.get(15)?,
    })
}

/// Stores one item through a prepared `UPSERT_ITEM`.
fn upsert(
    statement: &mut rusqlite::CachedStatement,
    source_id: i64,
    item: &NewItem,
    series_id: Option<i64>,
    position: usize,
    generation: i64,
) -> rusqlite::Result<()> {
    let d = &item.details;
    statement.execute(params![
        source_id, item.kind.as_str(), item.key, item.category, series_id, item.title, item.url,
        item.epg_id, normalize(&item.title), position as i64, generation, item.logo,
        d.plot, d.year, d.genre, d.rating, item.season
    ])?;
    Ok(())
}

/// A `LIKE` pattern matching text that contains `query`, which went through `normalize`.
fn like(query: &str) -> String {
    format!("%{query}%")
}

/// Seconds since 1970.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

/// Folds the different ways the same text can be typed: letter case, the Arabic and Persian
/// forms of ی and ک, and the zero-width non-joiner between parts of a Persian word.
pub fn normalize(text: &str) -> String {
    text.to_lowercase().replace('ي', "ی").replace('ك', "ک").replace('\u{200c}', "")
}

/// The player's folder in the platform's place for per-user app data.
pub fn folder() -> PathBuf {
    data_folder().join("player")
}

#[cfg(target_os = "linux")]
fn data_folder() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map_or_else(|| home().join(".local/share"), PathBuf::from)
}

#[cfg(target_os = "macos")]
fn data_folder() -> PathBuf {
    home().join("Library/Application Support")
}

#[cfg(target_os = "windows")]
fn data_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap())
}

#[cfg(not(target_os = "windows"))]
fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}
