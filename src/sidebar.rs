//! The library beside the video: a menu to switch playlists, then the playlist's tabs, search
//! box and list.

use crate::db::{Item, Kind, SourceKind};
use crate::{Player, Row, SIDEBAR, View, dialog, source_icon, source_view, ui};
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant};
use gpui_kit::component::input::Input;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::sidebar::SidebarHeader;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, FontWeight, SharedString, WeakEntity, Window, div,
    prelude::*, px, uniform_list,
};
use std::ops::Range;

/// Height of each row in the list, in logical pixels.
const ROW: f32 = 52.;
/// The poster grid: posters on each line, the width of each, with its padding, and the height
/// of a line, with the poster's and its title's.
const COLUMNS: usize = 3;
const CELL: f32 = 112.;
const GRID_LINE: f32 = 8. + (CELL - 8.) * 1.5 + 4. + 32. + 8.;

impl Player {
    pub(crate) fn sidebar(&self, cx: &Context<Self>) -> Div {
        v_flex()
            .w(px(SIDEBAR))
            .flex_none()
            .h_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(self.header(cx))
            .child(self.browser(cx))
    }

    /// What the library shows, which opens the menu of playlists, and a refresh button for a
    /// TV playlist.
    fn header(&self, cx: &Context<Self>) -> Div {
        let (icon, name) = match &self.view {
            View::Source { id, .. } => {
                let source = self.source(*id);
                (source_icon(source.kind), source.name.clone())
            }
            View::Favorites => (IconName::StarFill, "Favorites".to_string()),
            View::Recent => (IconName::Clock, "Recent".to_string()),
        };
        let tv = self.current().filter(|source| source.kind != SourceKind::Playlist);
        h_flex()
            .gap_1()
            .p_2()
            .child(
                SidebarHeader::new()
                    .flex_1()
                    .min_w_0()
                    .child(Icon::new(icon).text_color(cx.theme().primary))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(Icon::new(IconName::ChevronsUpDown).small().text_color(cx.theme().muted_foreground))
                    .dropdown_menu(self.library(cx)),
            )
            .children(tv.map(|source| {
                let id = source.id;
                Button::new("refresh")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .tooltip(format!("Refresh · updated {}", ui::ago(source.updated).to_lowercase()))
                    .loading(!self.loading.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| this.refresh(id, cx)))
            }))
            .child(
                Button::new("settings")
                    .ghost()
                    .icon(IconName::Settings)
                    .tooltip("Settings")
                    .on_click(|_, _, cx| dialog::settings(cx)),
            )
    }

    /// The menu of playlists, with favorites and history above them, and what can be done with
    /// the playlist on screen below.
    fn library(&self, cx: &Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let player = cx.weak_entity();
        let view = self.view.clone();
        let sources: Vec<_> = self.sources.iter().map(|source| (source.id, source.name.clone(), source.kind)).collect();
        let current = self.current().map(|source| (source.id, source.name.clone()));
        let tv = self.current().filter(|source| source.kind != SourceKind::Playlist).cloned();
        move |menu, _, _| {
            let show = |view: View| {
                let player = player.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    player.update(cx, |this, cx| this.show(view.clone(), window, cx)).ok();
                }
            };
            let menu = menu
                .min_w(px(SIDEBAR - 24.))
                .item(
                    PopupMenuItem::new("Favorites")
                        .icon(IconName::StarFill)
                        .checked(view == View::Favorites)
                        .on_click(show(View::Favorites)),
                )
                .item(
                    PopupMenuItem::new("Recent")
                        .icon(IconName::Clock)
                        .checked(view == View::Recent)
                        .on_click(show(View::Recent)),
                )
                .separator()
                .label("Playlists");
            let menu = sources.iter().fold(menu, |menu, (id, name, kind)| {
                let player = player.clone();
                let id = *id;
                menu.item(
                    PopupMenuItem::new(name.clone())
                        .icon(source_icon(*kind))
                        .checked(matches!(view, View::Source { id: shown, .. } if shown == id))
                        .on_click(move |_, window, cx| {
                            player
                                .update(cx, |this, cx| {
                                    let view = source_view(this.source(id));
                                    this.show(view, window, cx);
                                })
                                .ok();
                        }),
                )
            });
            let adder = player.clone();
            menu.separator()
                .item(PopupMenuItem::new("Add playlist…").icon(IconName::Plus).on_click(move |_, _, cx| {
                    dialog::add(adder.clone(), cx);
                }))
                .when_some(tv.clone(), |menu, source| {
                    menu.item(PopupMenuItem::new("Playlist info…").icon(IconName::Info).on_click(move |_, _, cx| {
                        dialog::info(source.clone(), cx);
                    }))
                })
                .when_some(current.clone(), |menu, (id, name)| {
                    let remover = player.clone();
                    menu.item(PopupMenuItem::new(format!("Remove “{name}”…")).icon(IconName::Trash).danger().on_click(
                        move |_, _, cx| {
                            remover.update(cx, |this, cx| this.confirm_remove(id, cx)).ok();
                        },
                    ))
                })
        }
    }

    /// A playlist's tabs, search and list, or favorites' or history's, or a movie's page.
    fn browser(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if let View::Source { open: Some(movie), .. } = &self.view
            && movie.kind == Kind::Movie
        {
            return self.movie(movie, cx);
        }
        let kinds = self.current().map_or(&[][..], |source| source.kind.kinds());
        let open = match self.view {
            View::Source { kind, .. } => kinds.iter().position(|shown| *shown == kind),
            View::Favorites | View::Recent => None,
        };
        let tabs = TabBar::new("kinds")
            .segmented()
            .w_full()
            .children(kinds.iter().map(|kind| Tab::new().label(kind.label())))
            .selected_index(open.unwrap_or_default())
            .on_click(cx.listener(move |this, index: &usize, window, cx| this.open_kind(kinds[*index], window, cx)));

        let series = match &self.view {
            View::Source { open: Some(series), .. } => Some(series),
            View::Source { .. } | View::Favorites | View::Recent => None,
        };
        let query = self.search.read(cx).value();
        let empty = match (&self.view, query.trim().is_empty()) {
            (_, false) => format!("Nothing matches “{}”", query.trim()),
            (View::Favorites, true) => "Star channels, movies and series to keep them here".into(),
            (View::Recent, true) => "What you watch shows up here".into(),
            (View::Source { kind: Kind::Video, .. }, true) => {
                "Paste a video's URL in the search box and press Enter to add it".into()
            }
            (View::Source { .. }, true) => "Nothing here yet".into(),
        };
        // Movies and series show as a grid of posters, everything else as a list.
        let grid = matches!(self.view, View::Source { kind: Kind::Movie | Kind::Series, open: None, .. })
            && matches!(self.rows.first(), Some(Row::Item(_)));
        let list = match (self.rows.is_empty(), grid) {
            (true, _) => Empty::new()
                .m_3()
                .header(
                    EmptyHeader::new()
                        .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(IconName::Search)))
                        .description(EmptyDescription::new().child(empty)),
                )
                .into_any_element(),
            // Only the rows in view are built, so lists of thousands stay fast.
            (false, false) => self.scrolling(
                uniform_list(
                    "rows",
                    self.rows.len(),
                    cx.processor(|this, rows: Range<usize>, _, cx| rows.map(|index| this.row(index, cx)).collect()),
                ),
            ),
            (false, true) => self.scrolling(
                uniform_list(
                    "grid",
                    self.rows.len().div_ceil(COLUMNS),
                    cx.processor(|this, lines: Range<usize>, _, cx| {
                        lines.map(|line| this.grid_line(line * COLUMNS, cx)).collect()
                    }),
                ),
            ),
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .when(kinds.len() > 1, |browser| browser.child(div().px_3().pb_2().child(tabs)))
            .child(
                div().px_3().pb_2().child(
                    Input::new(&self.search)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground)),
                ),
            )
            .child(self.nav(cx))
            .children(series.map(|series| self.details(series, cx)))
            .children(self.status(cx))
            .child(list)
            .into_any_element()
    }

    /// A list that fills the rest of the library, with a scrollbar.
    fn scrolling(&self, list: gpui_kit::UniformList) -> AnyElement {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(list.track_scroll(&self.scroll).size_full().px_2().pb_2())
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    /// Where in the playlist the list is, with the way back, an open series' seasons, and how
    /// much the list holds.
    fn nav(&self, cx: &Context<Self>) -> Div {
        let crumb = match &self.view {
            View::Source { open: Some(item), .. } => Some(item.title.clone()),
            View::Source { category: Some((_, name)), .. } => Some(name.clone()),
            View::Source { .. } | View::Favorites | View::Recent => None,
        };
        let place = match (&self.view, self.rows.first()) {
            (_, Some(Row::Category { .. })) => "Categories",
            (View::Favorites, _) => "Favorites",
            (View::Recent, _) => "Recently watched",
            (View::Source { kind, .. }, _) => kind.label(),
        };
        let series = matches!(self.view, View::Source { open: Some(_), .. });
        let season = self.season.or(self.seasons.first().copied()).unwrap_or_default();
        let seasons = self.seasons.clone();
        let player = cx.weak_entity();
        let season_menu = Button::new("season")
            .ghost()
            .small()
            .label(format!("Season {season}"))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                seasons.iter().fold(menu, |menu, &shown| {
                    let player = player.clone();
                    menu.item(PopupMenuItem::new(format!("Season {shown}")).checked(shown == season).on_click(
                        move |_, _, cx| {
                            player.update(cx, |this, cx| this.show_season(shown, cx)).ok();
                        },
                    ))
                })
            });
        h_flex()
            .h_8()
            .px_3()
            .gap_1()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .child(match crumb {
                Some(crumb) => h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(self.back_button(cx))
                    .child(div().min_w_0().truncate().child(crumb)),
                None => h_flex().flex_1().child(place),
            })
            .when(series && self.seasons.len() > 1, |nav| nav.child(season_menu))
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(self.rows.len().to_string()))
    }

    fn back_button(&self, cx: &Context<Self>) -> Button {
        Button::new("back")
            .ghost()
            .small()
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
                .mx_3()
                .mb_2()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child(format!("{text}{more}"))
                .into_any_element()
        });
        let failed = self.failed.as_ref().map(|text| {
            div()
                .mx_3()
                .mb_2()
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

    /// A series' poster, year, genre, rating and plot, above its episodes.
    fn details(&self, series: &Item, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        h_flex()
            .items_start()
            .gap_3()
            .mx_3()
            .mb_2()
            .child(poster(series, 72., cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(ui::meta(&series.details)))
                    .child(div().text_xs().line_clamp(6).child(series.details.plot.clone())),
            )
    }

    /// A movie's page: its poster, details and plot, with buttons to play it and star it.
    fn movie(&self, movie: &Item, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let id = movie.id;
        let play = match movie.progress() {
            Some(_) => format!("Resume · {}", ui::left(movie)),
            None => "Play".into(),
        };
        v_flex()
            .id("movie")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .h_8()
                    .px_3()
                    .gap_1()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.back_button(cx))
                    .child(div().min_w_0().truncate().child(Kind::Movie.label())),
            )
            .children(self.status(cx))
            .child(
                v_flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .pb_5()
                    .child(poster(movie, 180., cx))
                    .child(div().text_lg().text_center().font_weight(FontWeight::SEMIBOLD).child(movie.title.clone()))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(ui::meta(&movie.details)))
                    .children(movie.progress().map(|progress| {
                        Progress::new("movie-progress").value(progress as f32 * 100.).w_full().h_1()
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(
                                Button::new("play-movie")
                                    .primary()
                                    .flex_1()
                                    .icon(IconName::Play)
                                    .label(play)
                                    .on_click(cx.listener(|this, _, _, cx| this.play_open(cx))),
                            )
                            .child(
                                Button::new("star-movie")
                                    .outline()
                                    .icon(if movie.favorite { IconName::StarFill } else { IconName::Star })
                                    .tooltip(if movie.favorite { "Remove from favorites" } else { "Add to favorites" })
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(id, cx))),
                            ),
                    )
                    .child(div().w_full().text_sm().child(movie.details.plot.clone())),
            )
            .into_any_element()
    }

    /// A line of the poster grid: the items from `first` on, as many as fit.
    fn grid_line(&self, first: usize, cx: &Context<Self>) -> AnyElement {
        let last = (first + COLUMNS).min(self.rows.len());
        h_flex().h(px(GRID_LINE)).items_start().gap_2().children((first..last).map(|index| self.cell(index, cx))).into_any_element()
    }

    /// One poster of the grid, with its title, how much of it was watched, and its menu.
    fn cell(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Row::Item(item) = &self.rows[index] else {
            return div().into_any_element();
        };
        v_flex()
            .id(SharedString::from(format!("cell-{}", item.id)))
            .w(px(CELL))
            .gap_1()
            .p_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|cell| cell.bg(theme.list_hover))
            .child(
                div()
                    .relative()
                    .child(poster(item, CELL - 8., cx))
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
            .child(div().h_8().text_xs().line_clamp(2).child(item.title.clone()))
            .on_click(cx.listener(move |this, _, window, cx| this.activate(index, window, cx)))
            .context_menu(item_menu(cx.weak_entity(), item.clone()))
            .into_any_element()
    }

    /// One row of the list: a category to open, or an item with its picture, its star and a
    /// menu of what can be done with it.
    fn row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let open = cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(index, window, cx));
        match &self.rows[index] {
            Row::Category { key, name } => ListItem::new(SharedString::from(format!("category-{key}")))
                .h(px(ROW))
                .on_click(open)
                .child(
                    h_flex()
                        .gap_3()
                        .child(Icon::new(IconName::Folder).text_color(theme.muted_foreground))
                        .child(div().flex_1().min_w_0().truncate().text_sm().child(name.clone()))
                        .child(Icon::new(IconName::ChevronRight).small().text_color(theme.muted_foreground)),
                )
                .into_any_element(),
            Row::Item(item) => {
                let id = item.id;
                let playing = self.playing.as_ref().is_some_and(|playing| playing.id == id);
                let subtitle = self.subtitle(item);
                let star = Button::new(SharedString::from(format!("star-{id}")))
                    .ghost()
                    .small()
                    .icon(if item.favorite { IconName::StarFill } else { IconName::Star })
                    .tooltip(if item.favorite { "Remove from favorites" } else { "Add to favorites" })
                    .when(!item.favorite, |star| star.invisible().group_hover("row", |style| style.visible()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(id, cx)));
                // A channel's logo or a movie's poster, or else its initials.
                let picture = Avatar::new()
                    .name(item.title.clone())
                    .when(!item.logo.is_empty(), |picture| picture.src(item.logo.clone()))
                    .rounded(theme.radius);
                ListItem::new(SharedString::from(format!("item-{id}")))
                    .group("row")
                    .h(px(ROW))
                    .selected(playing)
                    .on_click(open)
                    .child(
                        h_flex()
                            .gap_3()
                            .child(picture)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_sm().child(item.title.clone()))
                                    .when(!subtitle.is_empty(), |text| {
                                        text.child(div().truncate().text_xs().text_color(theme.muted_foreground).child(subtitle))
                                    })
                                    .children(item.progress().map(|progress| {
                                        Progress::new(SharedString::from(format!("progress-{id}")))
                                            .value(progress as f32 * 100.)
                                            .h_1()
                                            .mt_1()
                                    })),
                            )
                            .when(playing, |row| row.child(Icon::new(IconName::Volume2).small().text_color(theme.primary)))
                            .child(star),
                    )
                    .context_menu(item_menu(cx.weak_entity(), item.clone()))
                    .into_any_element()
            }
        }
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

/// An item's poster, at a width, in the shape of a film poster, or its initials while it has none.
fn poster(item: &Item, width: f32, cx: &App) -> Avatar {
    Avatar::new()
        .name(item.title.clone())
        .when(!item.logo.is_empty(), |poster| poster.src(item.logo.clone()))
        .w(px(width))
        .h(px(width * 1.5))
        .rounded(cx.theme().radius)
}
