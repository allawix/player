//! The bar under the video: the seek bar, what's playing, and the playback buttons.

use crate::db::Kind;
use crate::ui::clock;
use crate::{Back, Next, Player, Previous, ToggleFullscreen, ToggleList, ToggleMute, TogglePause};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Placement, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::{Action, Context, Div, FontWeight, div, prelude::*};

impl Player {
    pub(crate) fn controls(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let mpv = &self.video.mpv;
        let (position, duration) = (mpv.number("time-pos"), mpv.number("duration"));
        let live = self.playing.as_ref().is_some_and(|item| item.kind == Kind::Live);
        let (muted, paused) = (mpv.flag("mute"), mpv.flag("pause"));
        let title = Some(mpv.text("media-title")).filter(|title| !title.is_empty());
        let title = title.or_else(|| self.playing.as_ref().map(|item| item.title.clone()));
        let on_now = self.playing.as_ref().map(|item| self.subtitle(item)).filter(|text| !text.is_empty());
        // The stream's full address, so it can be copied and opened elsewhere.
        let url = mpv.text("path");

        let time = |text: String| div().w_16().flex_none().text_xs().text_color(theme.muted_foreground).child(text);
        let seek = match live {
            true => h_flex().child(Tag::danger().xsmall().child("LIVE")),
            false => h_flex()
                .gap_3()
                .child(time(clock(position)))
                .child(Slider::new(&self.seek).flex_1())
                .child(time(clock(duration)).flex().justify_end()),
        };
        // Tooltips open sideways: above the bar is the video, whose surface would cover them.
        let button = |id: &'static str, icon: IconName, tooltip: &'static str, action: &dyn Action, side: Placement| {
            Button::new(id).ghost().icon(icon).tooltip_with_action(tooltip, action, None).tooltip_placement(side)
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
                        button("previous", IconName::SkipBack, "Previous", &Previous, Placement::Right)
                            .on_click(cx.listener(|this, _, _, cx| this.zap(-1, cx))),
                    )
                    .child(
                        button(
                            "play",
                            if paused { IconName::Play } else { IconName::Pause },
                            if paused { "Play" } else { "Pause" },
                            &TogglePause,
                            Placement::Right,
                        )
                        .primary()
                        .rounded(ButtonRounded::Large)
                        .on_click(cx.listener(|this, _, _, _| this.video.mpv.command(&["cycle", "pause"]))),
                    )
                    .child(
                        button("next", IconName::SkipForward, "Next", &Next, Placement::Right)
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
                            .tooltip_placement(Placement::Left)
                            .on_click(cx.listener(|this, _, window, cx| crate::dialog::tracks(this.video.mpv.clone(), window, cx))),
                    )
                    .child(
                        button(
                            "mute",
                            if muted { IconName::VolumeX } else { IconName::Volume2 },
                            "Mute",
                            &ToggleMute,
                            Placement::Left,
                        )
                        .on_click(cx.listener(|this, _, _, _| this.toggle_mute())),
                    )
                    .child(Slider::new(&self.volume).w_24().flex_none().mr_2())
                    .child(
                        button("fullscreen", IconName::Maximize, "Fullscreen", &ToggleFullscreen, Placement::Left)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.watch(true, cx);
                                window.toggle_fullscreen();
                            })),
                    )
                    // While watching: the list beside the video, and the way back to the library.
                    // While browsing: the way to the video.
                    .when(self.watching, |bar| {
                        bar.child(
                            button("list", IconName::PanelLeft, "List", &ToggleList, Placement::Left)
                                .selected(self.list)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_list(cx))),
                        )
                        .child(
                            button("library", IconName::LayoutGrid, "Library", &Back, Placement::Left)
                                .on_click(cx.listener(|this, _, _, cx| this.watch(false, cx))),
                        )
                    })
                    .when(!self.watching, |bar| {
                        bar.child(
                            Button::new("watch")
                                .ghost()
                                .icon(IconName::MonitorPlay)
                                .tooltip("Video")
                                .tooltip_placement(Placement::Left)
                                .on_click(cx.listener(|this, _, _, cx| this.watch(true, cx))),
                        )
                    }),
            )
    }
}
