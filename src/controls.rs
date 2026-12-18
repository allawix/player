//! The bar under the video: the seek bar, what's playing, and the playback buttons.

use crate::db::Kind;
use crate::mpv::Mpv;
use crate::ui::Text;
use crate::{Next, Player, Previous, ToggleFullscreen, ToggleList, ToggleMute, TogglePause};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::{Action, Anchor, Context, Div, Entity, FontWeight, PathPromptOptions, WeakEntity, Window, div, prelude::*, px};
use std::sync::Arc;

impl Player {
    pub(crate) fn controls(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let mpv = &self.video.mpv;
        let live = self.playing.as_ref().is_some_and(|item| item.kind == Kind::Live);
        // Movies and episodes can take audio and subtitles from files.
        let files = self.playing.as_ref().is_some_and(|item| matches!(item.kind, Kind::Movie | Kind::Episode));
        let (muted, paused) = (mpv.flag("mute"), mpv.flag("pause"));
        // The playlist's name for what plays, then the stream's own, when it reports one: mpv
        // names a stream by its file name until it does.
        let title = self.playing.as_ref().map(|item| item.title.clone());
        let stream = mpv.text("media-title");
        let stream = Some(stream).filter(|stream| *stream != mpv.text("filename") && Some(stream) != title.as_ref());
        let on_now = self.playing.as_ref().map(|item| self.subtitle(item)).filter(|text| !text.is_empty());
        // The stream's full address, so it can be copied and opened elsewhere. It's the item's,
        // not mpv's, which mpv drops when the stream fails to play.
        let url = self.playing.as_ref().map_or(String::new(), |item| item.url.clone());

        let time = |text: &Entity<Text>| div().w_16().flex_none().text_xs().text_color(theme.muted_foreground).child(text.clone());
        let seek = match live {
            true => h_flex().child(Tag::danger().xsmall().child("LIVE")),
            false => h_flex()
                .gap_3()
                .child(time(&self.position))
                .child(Slider::new(&self.seek).flex_1())
                .child(time(&self.length).flex().justify_end()),
        };
        // Tooltips open sideways: above the bar is the video, whose surface would cover them.
        let button = |id: &'static str, icon: IconName, tooltip: &'static str, action: &dyn Action| {
            Button::new(id).ghost().icon(icon).tooltip_with_action(tooltip, action, None)
        };

        v_flex()
            .h(gpui_kit::px(crate::CONTROLS))
            .flex_none()
            .justify_center()
            .gap_1()
            .px_4()
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .child(seek.h_5())
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        button("previous", IconName::SkipBack, "Previous", &Previous)
                            .on_click(cx.listener(|this, _, _, cx| this.zap(-1, cx))),
                    )
                    .child(
                        button(
                            "play",
                            if paused { IconName::Play } else { IconName::Pause },
                            if paused { "Play" } else { "Pause" },
                            &TogglePause,
                        )
                        .primary()
                        .rounded(ButtonRounded::Large)
                        .on_click(cx.listener(|this, _, _, _| this.video.mpv.command(&["cycle", "pause"]))),
                    )
                    .child(
                        button("next", IconName::SkipForward, "Next", &Next)
                            .on_click(cx.listener(|this, _, _, cx| this.zap(1, cx))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .ml_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(title.unwrap_or_else(|| "Nothing playing".into())),
                                    )
                                    .children(stream.map(|text| {
                                        div().min_w_0().truncate().text_color(theme.muted_foreground).child(text)
                                    }))
                                    .children(on_now.map(|text| {
                                        div().min_w_0().truncate().text_color(theme.muted_foreground).child(text)
                                    })),
                            )
                            .when(!url.is_empty(), |info| {
                                info.child(
                                    h_flex()
                                        .gap_1()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(url.clone()),
                                        )
                                        .child(Clipboard::new("copy-url").value(url).tooltip("Copy address").xsmall()),
                                )
                            }),
                    )
                    .child(
                        Button::new("tracks")
                            .ghost()
                            .icon(IconName::Captions)
                            .tooltip("Audio and subtitles")
                            .dropdown_menu_with_anchor(Anchor::BottomRight, tracks_menu(cx.weak_entity(), self.video.mpv.clone(), files)),
                    )
                    .child(
                        button(
                            "mute",
                            if muted { IconName::VolumeX } else { IconName::Volume2 },
                            "Mute",
                            &ToggleMute,
                        )
                        .on_click(cx.listener(|this, _, _, _| this.toggle_mute())),
                    )
                    .child(Slider::new(&self.volume).w_24().flex_none().mr_2())
                    .child(
                        button("fullscreen", IconName::Maximize, "Fullscreen", &ToggleFullscreen)
                            .on_click(|_, window, _| window.toggle_fullscreen()),
                    )
                    .child(
                        button("list", IconName::PanelLeft, "List", &ToggleList)
                            .selected(self.list)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_list(cx))),
                    )
,
            )
    }
}

/// The menu of the playing video's audio tracks and subtitles, with the ones playing ticked,
/// and, with `files`, a way to add either from a file. It's built as it opens, from the tracks
/// of what plays then. A track picked is kept for what plays, to play it again next time.
fn tracks_menu(
    player: WeakEntity<Player>,
    mpv: Arc<Mpv>,
    files: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let pick = |menu: PopupMenu, property: &'static str, (id, label, playing): (String, String, bool)| {
            let player = player.clone();
            menu.item(PopupMenuItem::new(label).checked(playing).on_click(move |_, _, cx| {
                player.update(cx, |this, _| this.pick_track(property, &id)).ok();
            }))
        };
        let menu = menu.min_w(px(240.)).max_h(px(480.)).scrollable(true).label("Audio");
        let menu = tracks(&mpv, "audio").into_iter().fold(menu, |menu, track| pick(menu, "aid", track));
        let menu = menu.when(files, |menu| menu.item(add_file(player.clone(), "audio-add", "aid")));
        let subtitles = tracks(&mpv, "sub");
        let off = !subtitles.iter().any(|(_, _, playing)| *playing);
        let menu = pick(menu.separator().label("Subtitles"), "sid", ("no".into(), "Off".into(), off));
        let menu = subtitles.into_iter().fold(menu, |menu, track| pick(menu, "sid", track));
        menu.when(files, |menu| menu.item(add_file(player.clone(), "sub-add", "sid")))
    }
}

/// A menu item that asks for a file, then adds it to the video as a track and plays it: `add`
/// is `audio-add` or `sub-add`, and `property` the track's, `aid` or `sid`.
fn add_file(player: WeakEntity<Player>, add: &'static str, property: &'static str) -> PopupMenuItem {
    PopupMenuItem::new("From a file…").icon(IconName::Folder).on_click(move |_, _, cx| {
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: None };
        let (paths, player) = (cx.prompt_for_paths(options), player.clone());
        cx.spawn(async move |cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                for path in paths {
                    player.update(cx, |this, _| this.add_track_file(add, property, &path.to_string_lossy())).ok();
                }
            }
        })
        .detach();
    })
}

/// The tracks of one type, "audio" or "sub": each one's mpv id and label, and whether it plays.
fn tracks(mpv: &Mpv, kind: &str) -> Vec<(String, String, bool)> {
    let count = mpv.number("track-list/count") as usize;
    (0..count)
        .filter(|n| mpv.text(&format!("track-list/{n}/type")) == kind)
        .map(|n| {
            let field = |name: &str| mpv.text(&format!("track-list/{n}/{name}"));
            let id = field("id");
            let named: Vec<_> = [field("title"), field("lang")].into_iter().filter(|part| !part.is_empty()).collect();
            let label = match named.is_empty() {
                true => format!("Track {id}"),
                false => named.join(" · "),
            };
            (id, label, mpv.flag(&format!("track-list/{n}/selected")))
        })
        .collect()
}
