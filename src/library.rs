//! The library. While nothing plays: a navigation column on the left, with the playlist
//! switcher and the kinds of item and their categories, then the main area with a list of
//! channels, a grid of posters, or a movie's or series' page. While something plays: a list
//! beside the video, to switch channels or episodes.

use crate::db::{Item, Kind, SourceKind};
use crate::{NAV, PANEL, Player, View, dialog, source_icon, source_view, ui};
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle};
use gpui_kit::component::input::Input;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::sidebar::SidebarHeader;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, FontWeight, Pixels, SharedString, UniformList,
    UniformListScrollHandle, WeakEntity, Window, div, linear_color_stop, linear_gradient, prelude::*, px, uniform_list,
};
use std::ops::Range;

/// Height of a row of the main area's list, and of the list beside the video, in logical pixels.
const ROW: f32 = 64.;
const PANEL_ROW: f32 = 52.;
/// The poster grid: the width of a cell, with its padding, the space between cells, and the
/// height of a line, with the poster's and its title's.
const CELL: f32 = 168.;
const GAP: f32 = 12.;
const POSTER: f32 = CELL - 8.;
const GRID_LINE: f32 = 8. + POSTER * 1.5 + 4. + 40. + GAP;

/// How many posters fit on a line of a main area this wide.
pub fn columns(width: Pixels) -> usize {
    ((f32::from(width) - 32. + GAP) / (CELL + GAP)).max(1.) as usize
}

impl Player {
    /// The navigation column: the playlist switcher, favorites and history, and the playlist's
    /// kinds of item and their categories.
    pub(crate) fn nav(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let home = self.source(self.home);
        let (kind, category) = match &self.view {
            View::Source { kind, category, .. } => (Some(*kind), category.as_ref().map(|(key, _)| key.clone())),
            View::Favorites | View::Recent => (None, None),
        };
        let entry = |id: &'static str, icon: IconName, label: &'static str, selected: bool| {
            ListItem::new(id)
                .selected(selected)
                .child(h_flex().gap_2().text_sm().child(Icon::new(icon).small()).child(label))
        };
        let heading = |text: &'static str| {
            div().px_3().pt_4().pb_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text)
        };
        let kinds = home.kind.kinds().iter().map(|&shown| {
            entry(shown.label(), kind_icon(shown), shown.label(), kind == Some(shown))
                .on_click(cx.listener(move |this, _, window, cx| this.open_kind(shown, window, cx)))
        });
        let categories = uniform_list(
            "categories",
            self.categories.len() + 1,
            cx.processor(move |this, rows: Range<usize>, _, cx| {
                rows.map(|index| this.category(index, category.as_deref(), cx)).collect()
            }),
        );

        v_flex()
            .w(px(NAV))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .gap_1()
                    .p_2()
                    .child(self.playlist(cx))
                    .child(
                        Button::new("settings")
                            .ghost()
                            .icon(IconName::Settings)
                            .tooltip("Settings")
                            .on_click(|_, window, cx| dialog::settings(window, cx)),
                    ),
            )
            .child(
                v_flex()
                    .px_2()
                    .child(
                        entry("favorites", IconName::Star, "Favorites", self.view == View::Favorites)
                            .on_click(cx.listener(|this, _, window, cx| this.show(View::Favorites, window, cx))),
                    )
                    .child(
                        entry("recent", IconName::Clock, "Continue watching", self.view == View::Recent)
                            .on_click(cx.listener(|this, _, window, cx| this.show(View::Recent, window, cx))),
                    )
                    .child(heading("Browse"))
                    .children(kinds),
            )
            .when(!self.categories.is_empty(), |nav| {
                nav.child(heading("Categories")).child(self.scrolling(categories, &self.categories_scroll).px_2())
            })
            .when(self.categories.is_empty(), |nav| nav.child(div().flex_1()))
    }

    /// One row of the categories: all of them first, then each.
    fn category(&self, index: usize, selected: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let category = index.checked_sub(1).map(|index| self.categories[index].clone());
        let key = category.as_ref().map(|(key, _)| key.as_str());
        let name = category.as_ref().map_or("All", |(_, name)| name.as_str());
        ListItem::new(SharedString::from(format!("category-{index}")))
            .selected(key == selected)
            .child(div().truncate().text_sm().child(name.to_string()))
            .on_click(cx.listener(move |this, _, window, cx| this.show_category(category.clone(), window, cx)))
            .into_any_element()
    }

    /// The playlist shown, which opens the menu of playlists.
    fn playlist(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let home = self.source(self.home);
        SidebarHeader::new()
            .flex_1()
            .min_w_0()
            .child(Icon::new(source_icon(home.kind)).text_color(theme.primary))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(home.name.clone()))
            .child(Icon::new(IconName::ChevronsUpDown).small().text_color(theme.muted_foreground))
            .dropdown_menu(self.playlists(cx))
    }

    /// The menu of playlists, and what can be done with the one shown.
    fn playlists(&self, cx: &Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let player = cx.weak_entity();
        let home = self.source(self.home).clone();
        let sources: Vec<_> = self.sources.iter().map(|source| (source.id, source.name.clone(), source.kind)).collect();
        move |menu, _, _| {
            let menu = sources.iter().fold(menu.min_w(px(NAV - 16.)).label("Playlists"), |menu, (id, name, kind)| {
                let (player, id) = (player.clone(), *id);
                menu.item(PopupMenuItem::new(name.clone()).icon(source_icon(*kind)).checked(id == home.id).on_click(
                    move |_, window, cx| {
                        player
                            .update(cx, |this, cx| {
                                let view = source_view(this.source(id));
                                this.show(view, window, cx);
                            })
                            .ok();
                    },
                ))
            });
            let (adder, editor, remover, info) = (player.clone(), player.clone(), player.clone(), home.clone());
            let edited = home.clone();
            let id = home.id;
            menu.separator()
                .item(PopupMenuItem::new("Add playlist…").icon(IconName::Plus).on_click(move |_, window, cx| {
                    dialog::add(adder.clone(), window, cx);
                }))
                .item(PopupMenuItem::new("Edit playlist…").icon(IconName::Pencil).on_click(move |_, window, cx| {
                    dialog::edit(editor.clone(), edited.clone(), window, cx);
                }))
                .when(home.kind != SourceKind::Playlist, |menu| {
                    menu.item(PopupMenuItem::new("Playlist info…").icon(IconName::Info).on_click(move |_, window, cx| {
                        dialog::info(info.clone(), window, cx);
                    }))
                })
                .item(PopupMenuItem::new(format!("Remove “{}”…", home.name)).icon(IconName::Trash).danger().on_click(
                    move |_, window, cx| {
                        remover.update(cx, |this, cx| this.confirm_remove(id, window, cx)).ok();
                    },
                ))
        }
    }

    /// The main area while browsing: what's shown and the search box, then the channels,
    /// posters, or a movie's or series' page.
    pub(crate) fn browse(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let open = match &self.view {
            View::Source { open, .. } => open.as_ref(),
            View::Favorites | View::Recent => None,
        };
        let title = match &self.view {
            View::Favorites => "Favorites".to_string(),
            View::Recent => "Continue watching".to_string(),
            View::Source { open: Some(item), .. } => item.title.clone(),
            View::Source { category: Some((_, name)), .. } => name.clone(),
            View::Source { kind, .. } => kind.label().to_string(),
        };
        let home = self.source(self.home);
        let refresh = (home.kind != SourceKind::Playlist && self.view != View::Favorites && self.view != View::Recent)
            .then(|| {
                let id = home.id;
                Button::new("refresh")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .tooltip(format!("Refresh · updated {}", ui::ago(home.updated).to_lowercase()))
                    .loading(!self.loading.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| this.refresh(id, cx)))
            });
        let bar = h_flex()
            .h(px(56.))
            .flex_none()
            .px_4()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .children(open.map(|_| self.back_button(cx)))
            .child(div().min_w_0().truncate().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(open.is_none_or(|item| item.kind == Kind::Series), |bar| {
                bar.child(div().text_sm().text_color(theme.muted_foreground).child(self.rows.len().to_string()))
            })
            .child(div().flex_1())
            .children(refresh)
            .when(open.is_none_or(|item| item.kind == Kind::Series), |bar| bar.child(self.search_box(cx).w_72()));
        let content = match open {
            Some(movie) if movie.kind == Kind::Movie => self.movie(movie, cx),
            Some(series) => self.series(series, cx),
            None => self.items(cx),
        };
        v_flex().flex_1().min_w_0().h_full().child(bar).children(self.status(cx)).child(content)
    }

    /// The list beside the video while watching: the channels or episodes around the one
    /// playing, to switch to another.
    pub(crate) fn panel(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let title = match &self.view {
            View::Favorites => "Favorites".to_string(),
            View::Recent => "Continue watching".to_string(),
            View::Source { open: Some(series), .. } if series.kind == Kind::Series => series.title.clone(),
            View::Source { category: Some((_, name)), .. } => name.clone(),
            View::Source { kind, .. } => kind.label().to_string(),
        };
        v_flex()
            .w(px(PANEL))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(h_flex().px_2().pt_2().child(self.playlist(cx)))
            .child(
                h_flex()
                    .h_12()
                    .px_2()
                    .gap_1()
                    .child(
                        Button::new("library")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .tooltip("Close the video")
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    )
                    .child(self.category_menu(title, cx))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(self.rows.len().to_string())),
            )
            .child(div().px_2().pb_2().child(self.search_box(cx)))
            .child(self.rows_list(cx))
    }

    /// The list's title, which opens a menu of the kind's categories when there are any, to
    /// switch to another without leaving the video.
    fn category_menu(&self, title: String, cx: &Context<Self>) -> AnyElement {
        let button = Button::new("category").ghost().flex_1().min_w_0().justify_start().label(title);
        let (View::Source { category, open: None | Some(Item { kind: Kind::Movie, .. }), .. }, false) =
            (&self.view, self.categories.is_empty())
        else {
            return button.into_any_element();
        };
        let selected = category.as_ref().map(|(key, _)| key.clone());
        let choices: Vec<Option<(String, String)>> =
            std::iter::once(None).chain(self.categories.iter().cloned().map(Some)).collect();
        let player = cx.weak_entity();
        button
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.min_w(px(PANEL - 16.)).max_h(px(480.)).scrollable(true);
                choices.iter().fold(menu, |menu, choice| {
                    let (player, choice) = (player.clone(), choice.clone());
                    let key = choice.as_ref().map(|(key, _)| key.clone());
                    let name = choice.as_ref().map_or("All".to_string(), |(_, name)| name.clone());
                    menu.item(PopupMenuItem::new(name).checked(key == selected).on_click(move |_, window, cx| {
                        player.update(cx, |this, cx| this.show_category(choice.clone(), window, cx)).ok();
                    }))
                })
            })
            .into_any_element()
    }

    fn search_box(&self, cx: &Context<Self>) -> Input {
        Input::new(&self.search)
            .small()
            .cleanable(true)
            .prefix(Icon::new(IconName::Search).small().text_color(cx.theme().muted_foreground))
    }

    fn back_button(&self, cx: &Context<Self>) -> Button {
        Button::new("back")
            .ghost()
            .icon(IconName::ChevronLeft)
            .tooltip("Back")
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
    }

    /// What the downloads are doing, and why the last one that failed failed.
    fn status(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let loading = self.loading.last().map(|text| {
            let more = match self.loading.len() {
                1 => String::new(),
                count => format!(" (+{} more)", count - 1),
            };
            h_flex()
                .px_4()
                .py_2()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child(format!("{text}{more}"))
                .into_any_element()
        });
        let failed = self.failed.as_ref().map(|text| {
            div()
                .px_4()
                .py_2()
                .child(Alert::error("status", text.clone()).title("Couldn't load it").on_close(cx.listener(
                    |this, _, _, cx| {
                        this.failed = None;
                        cx.notify();
                    },
                )))
                .into_any_element()
        });
        loading.into_iter().chain(failed).collect()
    }

    /// The items shown: movies and series as a grid of posters, everything else as a list.
    fn items(&self, cx: &Context<Self>) -> AnyElement {
        let grid = matches!(self.view, View::Source { kind: Kind::Movie | Kind::Series, .. });
        match (self.rows.is_empty(), grid) {
            (true, _) => self.empty(cx),
            (false, false) => self.rows_list(cx).into_any_element(),
            // Only the lines in view are built, so lists of thousands stay fast.
            (false, true) => {
                let lines = uniform_list(
                    "grid",
                    self.rows.len().div_ceil(self.columns),
                    cx.processor(|this, lines: Range<usize>, _, cx| {
                        lines.map(|line| this.grid_line(line * this.columns, cx)).collect()
                    }),
                );
                self.scrolling(lines, &self.scroll).px_4().pt_4().into_any_element()
            }
        }
    }

    /// The rows as a list, for channels, videos and episodes.
    fn rows_list(&self, cx: &Context<Self>) -> Div {
        let rows = uniform_list(
            "rows",
            self.rows.len(),
            cx.processor(|this, rows: Range<usize>, _, cx| rows.map(|index| this.row(index, cx)).collect()),
        );
        self.scrolling(rows, &self.scroll).px_2()
    }

    /// A list that fills the rest of its column, with a scrollbar.
    fn scrolling(&self, list: UniformList, scroll: &UniformListScrollHandle) -> Div {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(list.track_scroll(scroll).size_full().pb_2())
            .vertical_scrollbar(scroll)
    }

    /// What a newcomer sees, with no playlist yet: a way to add one.
    pub(crate) fn welcome(&self, cx: &Context<Self>) -> Empty {
        let player = cx.weak_entity();
        Empty::new()
            .flex_1()
            .header(
                EmptyHeader::new()
                    .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(IconName::Tv)))
                    .title(EmptyTitle::new().child("Add a playlist"))
                    .description(
                        EmptyDescription::new()
                            .child("The address of an M3U list, or the Xtream Codes login your IPTV provider gave you."),
                    ),
            )
            .content(EmptyContent::new().child(Button::new("welcome-add").primary().label("Add playlist").on_click(
                move |_, window, cx| dialog::add(player.clone(), window, cx),
            )))
    }

    fn empty(&self, cx: &Context<Self>) -> AnyElement {
        let query = self.search.read(cx).value();
        let text = match (&self.view, query.trim().is_empty()) {
            (_, false) => format!("Nothing matches “{}”", query.trim()),
            (View::Favorites, true) => "Star channels, movies and series to keep them here".into(),
            (View::Recent, true) => "What you watch shows up here".into(),
            (View::Source { kind: Kind::Video, .. }, true) => {
                "Paste a video's URL in the search box and press Enter to add it".into()
            }
            (View::Source { .. }, true) => "Nothing here yet".into(),
        };
        Empty::new()
            .m_4()
            .header(
                EmptyHeader::new()
                    .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(IconName::Search)))
                    .description(EmptyDescription::new().child(text)),
            )
            .into_any_element()
    }

    /// A movie's page: its poster, details and plot, with buttons to play it and star it.
    fn movie(&self, movie: &Item, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let id = movie.id;
        let play = match movie.progress() {
            Some(_) => format!("Resume · {}", ui::left(movie)),
            None => "Play".into(),
        };
        div()
            .id("movie")
            .flex_1()
            .min_h_0()
            .bg(glow(cx))
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_start()
                    .gap_8()
                    .p_8()
                    .child(poster(movie, 240., cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(720.))
                            .gap_4()
                            .child(div().text_3xl().font_weight(FontWeight::BOLD).child(movie.title.clone()))
                            .child(div().text_color(theme.muted_foreground).child(ui::meta(&movie.details)))
                            .children(movie.progress().map(|progress| {
                                Progress::new("movie-progress").value(progress as f32 * 100.).w(px(320.)).h_1()
                            }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("play-movie")
                                            .primary()
                                            .large()
                                            .icon(IconName::Play)
                                            .label(play)
                                            .on_click(cx.listener(|this, _, _, cx| this.play_open(cx))),
                                    )
                                    .child(
                                        Button::new("star-movie")
                                            .outline()
                                            .large()
                                            .icon(if movie.favorite { IconName::StarFill } else { IconName::Star })
                                            .label(if movie.favorite { "In favorites" } else { "Add to favorites" })
                                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(id, cx))),
                                    ),
                            )
                            .child(div().line_height(px(24.)).child(movie.details.plot.clone())),
                    ),
            )
            .into_any_element()
    }

    /// A series' page: its poster, details and plot, its seasons, and the season's episodes.
    fn series(&self, series: &Item, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let season = self.season.or(self.seasons.first().copied()).unwrap_or_default();
        let seasons = self.seasons.clone();
        let tabs = TabBar::new("seasons")
            .underline()
            .px_4()
            .children(seasons.iter().map(|season| Tab::new().label(format!("Season {season}"))))
            .selected_index(seasons.iter().position(|shown| *shown == season).unwrap_or_default())
            .on_click(cx.listener(move |this, index: &usize, _, cx| this.show_season(seasons[*index], cx)));
        let episodes = match self.rows.is_empty() {
            true => self.empty(cx),
            false => self.rows_list(cx).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .bg(glow(cx))
            .child(
                h_flex()
                    .items_start()
                    .gap_6()
                    .p_6()
                    .child(poster(series, 140., cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(720.))
                            .gap_2()
                            .child(div().text_2xl().font_weight(FontWeight::BOLD).child(series.title.clone()))
                            .child(div().text_color(theme.muted_foreground).child(ui::meta(&series.details)))
                            .child(div().text_sm().line_clamp(6).child(series.details.plot.clone())),
                    ),
            )
            .when(self.seasons.len() > 1, |page| page.child(tabs))
            .child(episodes)
            .into_any_element()
    }

    /// A line of the poster grid: the items from `first` on, as many as fit.
    fn grid_line(&self, first: usize, cx: &Context<Self>) -> AnyElement {
        let last = (first + self.columns).min(self.rows.len());
        h_flex()
            .h(px(GRID_LINE))
            .items_start()
            .gap(px(GAP))
            .children((first..last).map(|index| self.cell(index, cx)))
            .into_any_element()
    }

    /// One poster of the grid, with its title, how much of it was watched, and its menu.
    fn cell(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let item = &self.rows[index];
        let primary = theme.primary;
        v_flex()
            .id(SharedString::from(format!("cell-{}", item.id)))
            .group("cell")
            .w(px(CELL))
            .gap_2()
            .p_1()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .rounded(theme.radius_lg)
                    .shadow_lg()
                    .border_2()
                    .border_color(gpui_kit::transparent_black())
                    .group_hover("cell", |poster| poster.border_color(primary))
                    .child(poster(item, POSTER - 4., cx))
                    .children(item.favorite.then(|| {
                        div().absolute().top_1().right_1().child(Icon::new(IconName::StarFill).small().text_color(theme.warning))
                    }))
                    .children(item.progress().map(|progress| {
                        div().absolute().bottom_1().left_1().right_1().child(
                            Progress::new(SharedString::from(format!("progress-{}", item.id)))
                                .value(progress as f32 * 100.)
                                .h_1(),
                        )
                    })),
            )
            .child(
                div()
                    .h_10()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .group_hover("cell", |title| title.text_color(primary))
                    .child(item.title.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.activate(index, window, cx)))
            .context_menu(item_menu(cx.weak_entity(), item.clone()))
            .into_any_element()
    }

    /// One row of a list: an item's picture, title and line under it, and its star. A channel
    /// shows what's on, how far along it is, and, in the main area, what's next.
    fn row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let item = &self.rows[index];
        let id = item.id;
        let wide = self.playing.is_none();
        let playing = self.playing.as_ref().is_some_and(|playing| playing.id == id);
        let last = self.last == Some(id);
        let now = crate::db::now();
        let programs = match item.kind {
            Kind::Live => self.now_next(item),
            Kind::Video | Kind::Movie | Kind::Series | Kind::Episode => Vec::new(),
        };
        let on_now = programs.iter().find(|program| program.start <= now);
        let next = programs.iter().find(|program| program.start > now);
        let subtitle = on_now.map_or_else(|| self.subtitle(item), |program| program.title.clone());
        let progress = self.progress(item);
        // What plays shows how far along it is as it plays, on a bar that draws itself.
        let bar = match playing && (item.kind != Kind::Live || progress.is_some()) {
            true => Some(self.played.clone().into_any_element()),
            false => progress.map(|progress| {
                let id = SharedString::from(format!("progress-{id}"));
                Progress::new(id).value(progress as f32 * 100.).h_1().into_any_element()
            }),
        };
        let star = Button::new(SharedString::from(format!("star-{id}")))
            .ghost()
            .small()
            .icon(if item.favorite { IconName::StarFill } else { IconName::Star })
            .tooltip(if item.favorite { "Remove from favorites" } else { "Add to favorites" })
            .when(!item.favorite, |star| star.invisible().group_hover("row", |style| style.visible()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(id, cx)));
        let picture = Avatar::new()
            .name(item.title.clone())
            .when(!item.logo.is_empty(), |picture| picture.src(item.logo.clone()))
            .rounded(theme.radius)
            .when(wide, |picture| picture.size_10());
        ListItem::new(SharedString::from(format!("item-{id}")))
            .group("row")
            .h(px(if wide { ROW } else { PANEL_ROW }))
            .selected(last)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(index, window, cx)))
            .child(
                h_flex()
                    .gap_3()
                    .child(picture)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(item.title.clone()))
                            .when(!subtitle.is_empty(), |text| {
                                text.child(div().truncate().text_xs().text_color(theme.muted_foreground).child(subtitle))
                            })
                            .children(bar.map(|bar| div().mt_1().max_w(px(240.)).child(bar))),
                    )
                    .children(next.filter(|_| wide).map(|program| {
                        div()
                            .w_1_3()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Next · {}", program.title))
                    }))
                    .when(playing, |row| row.child(Icon::new(IconName::Volume2).small().text_color(theme.primary)))
                    .child(star),
            )
            .context_menu(item_menu(cx.weak_entity(), item.clone()))
            .into_any_element()
    }
}

/// The menu of what can be done with an item: star it, copy its address, and remove it from a
/// playlist of the user's own.
fn item_menu(
    player: WeakEntity<Player>,
    item: Item,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let id = item.id;
        let (starrer, remover, url) = (player.clone(), player.clone(), item.url.clone());
        let star = match item.favorite {
            true => PopupMenuItem::new("Remove from favorites").icon(IconName::StarFill),
            false => PopupMenuItem::new("Add to favorites").icon(IconName::Star),
        };
        menu.item(star.on_click(move |_, _, cx| {
            starrer.update(cx, |this, cx| this.toggle_favorite(id, cx)).ok();
        }))
        .when(!url.is_empty(), |menu| {
            menu.item(PopupMenuItem::new("Copy address").icon(IconName::Copy).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            }))
        })
        .when(item.kind == Kind::Video, |menu| {
            menu.separator().item(PopupMenuItem::new("Remove from playlist").icon(IconName::Trash).danger().on_click(
                move |_, _, cx| {
                    remover.update(cx, |this, cx| this.remove_item(id, cx)).ok();
                },
            ))
        })
    }
}

/// A soft glow of the primary color at the top of a movie's or series' page, fading out.
fn glow(cx: &App) -> gpui_kit::Background {
    let theme = cx.theme();
    linear_gradient(
        180.,
        linear_color_stop(theme.primary.opacity(0.16), 0.),
        linear_color_stop(theme.background.opacity(0.), 0.55),
    )
}

/// An item's poster, at a width, in the shape of a film poster, or its initials while it has none.
fn poster(item: &Item, width: f32, cx: &App) -> Avatar {
    Avatar::new()
        .name(item.title.clone())
        .when(!item.logo.is_empty(), |poster| poster.src(item.logo.clone()))
        .w(px(width))
        .h(px(width * 1.5))
        .rounded(cx.theme().radius_lg)
}

fn kind_icon(kind: Kind) -> IconName {
    match kind {
        Kind::Video => IconName::ListVideo,
        Kind::Live => IconName::Tv,
        Kind::Movie => IconName::Film,
        Kind::Series | Kind::Episode => IconName::Clapperboard,
    }
}
