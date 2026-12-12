use super::{
    app::{App, Message},
    icons::{icon, Kind},
    style::Palette,
};
use crate::desktop::{self, Appearance, Page};
use iced::{
    widget::{
        button, column, container, mouse_area, pick_list, row, rule, scrollable, text, text_input,
        toggler, Space,
    },
    Alignment, Element, Font, Length,
};
fn title(value: impl Into<String>, size: impl Into<iced::Pixels>) -> iced::widget::Text<'static> {
    text(value.into()).size(size).font(Font {
        weight: iced::font::Weight::Semibold,
        ..Font::with_name("Segoe UI Variable Text")
    })
}
fn action<'a>(
    label: impl Into<String>,
    event: Option<Message>,
    p: Palette,
    primary: bool,
) -> Element<'a, Message> {
    let mut b = button(text(label.into()).size(14))
        .padding([11, 18])
        .style(p.button(primary, false));
    if let Some(event) = event {
        b = b.on_press(event)
    }
    b.into()
}
fn field<'a>(
    label: &'static str,
    value: &'a str,
    placeholder: &'a str,
    send: fn(String) -> Message,
    enabled: bool,
) -> Element<'a, Message> {
    column![
        text(label).size(13),
        text_input(placeholder, value)
            .padding(12)
            .size(15)
            .on_input_maybe(enabled.then_some(send))
            .style(|theme, status| Palette::for_theme(theme).input(status))
    ]
    .spacing(8)
    .into()
}
fn subtitle<'a>(value: impl Into<String>, p: Palette) -> iced::widget::Text<'a> {
    text(value.into()).size(13).color(p.muted)
}
fn card<'a>(content: impl Into<Element<'a, Message>>, p: Palette) -> Element<'a, Message> {
    container(content)
        .padding(22)
        .style(move |_| p.card())
        .into()
}
fn status(app: &App) -> &'static str {
    match &app.active {
        Some(s) if s.window.ready() => "Streaming",
        Some(_) => "Connecting…",
        None if app.busy() => "Connecting…",
        None => "Saved computer",
    }
}
pub fn view(app: &App, id: iced::window::Id) -> Element<'_, Message> {
    let p = Palette::new(app.book.appearance);
    if app.overlay == Some(id) {
        return overlay(app, p);
    }
    let dots = row![
        button(text("●").color(iced::Color::from_rgb8(255, 96, 88)))
            .padding(2)
            .style(button::text)
            .on_press(Message::Close(app.main)),
        button(text("●").color(iced::Color::from_rgb8(255, 191, 47)))
            .padding(2)
            .style(button::text)
            .on_press(Message::Minimize),
        button(text("●").color(iced::Color::from_rgb8(40, 201, 65)))
            .padding(2)
            .style(button::text)
            .on_press(Message::Maximize)
    ]
    .spacing(6);
    let drag = mouse_area(
        container(
            row![
                title("EvoParseq", 17),
                Space::new().width(Length::Fill),
                subtitle("Your computers, your connection", p)
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 18]),
    )
    .on_press(Message::Drag(app.main));
    let caption = row![
        dots,
        drag,
        action(
            app.book.appearance.to_string(),
            Some(Message::Appearance(
                if app.book.appearance == Appearance::Dark {
                    Appearance::Light
                } else {
                    Appearance::Dark
                }
            )),
            p,
            false
        )
    ]
    .align_y(Alignment::Center)
    .padding([10, 18])
    .spacing(18);
    let mut nav = column![
        title("EvoParseq", 22),
        subtitle("REMOTE DESKTOP", p),
        Space::new().height(22)
    ]
    .spacing(8);
    for (page, _, label) in desktop::NAVIGATION {
        let kind = match page {
            Page::Hosts => Kind::Computer,
            Page::Settings => Kind::Settings,
            Page::Diagnostics => Kind::Stats,
            _ => Kind::Identity,
        };
        nav = nav.push(
            button(
                row![icon(kind, p.muted), text(label).size(15)]
                    .spacing(12)
                    .align_y(Alignment::Center),
            )
            .padding([13, 15])
            .width(Length::Fill)
            .style(p.button(false, app.edit.page == page))
            .on_press(Message::Navigate(page)),
        );
    }
    let identity_card = column![
        subtitle("Your client key", p),
        text(desktop::short_key(&app.public)).size(12),
        action("Copy key", Some(Message::CopyKey), p, false)
    ]
    .spacing(10);
    let side = container(
        nav.push(Space::new().height(Length::Fill))
            .push(card(identity_card, p)),
    )
    .padding(22)
    .width(desktop::SIDEBAR)
    .height(Length::Fill)
    .style(move |_| p.sidebar());
    let content = match app.edit.page {
        Page::Hosts => hosts(app, p),
        Page::Add => add_host(app, p),
        Page::Identity => identity(app, p),
        Page::Settings => settings(app, p),
        Page::Diagnostics => diagnostics(app, p),
    };
    let mut body = column![content].spacing(18).width(Length::Fill);
    if let Some(error) = &app.edit.error {
        body = body.push(
            container(
                text(error)
                    .size(14)
                    .color(iced::Color::from_rgb8(235, 111, 111)),
            )
            .padding(14)
            .style(move |_| p.card()),
        );
    }
    let main = row![
        side,
        container(scrollable(body).height(Length::Fill))
            .padding(30)
            .width(Length::Fill)
    ];
    container(column![caption, rule::horizontal(1), main].height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| {
            let mut s = p.card();
            s.background = Some(p.bg.into());
            s.border.radius = 22.into();
            s
        })
        .into()
}
fn hosts(app: &App, p: Palette) -> Element<'_, Message> {
    let header = row![
        column![
            title("Your computers", desktop::HEADING),
            subtitle("A direct connection to the places you work.", p)
        ]
        .spacing(8),
        Space::new().width(Length::Fill),
        action("+  Add host", Some(Message::Navigate(Page::Add)), p, false)
    ]
    .align_y(Alignment::Center);
    let mut list = column![].spacing(14);
    for (index, host) in app.book.hosts.iter().enumerate() {
        let selected = app.edit.selected == Some(index);
        let description = column![
            title(host.name.clone(), 19),
            subtitle(desktop::short_key(&host.public_key), p),
            subtitle(
                if app.is_active_host(&host.public_key) {
                    status(app)
                } else {
                    "Saved computer"
                },
                p
            )
        ]
        .spacing(8)
        .width(Length::Fill);
        let choose = button(
            row![
                container(icon(Kind::Computer, p.accent)).padding(10),
                description
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .width(Length::Fill)
        .style(p.button(false, false))
        .on_press(Message::Select(index));
        list = list.push(
            container(
                row![
                    choose,
                    row![action(
                        "Connect",
                        (!app.busy()).then_some(Message::ConnectTo(index)),
                        p,
                        true
                    )]
                    .align_y(Alignment::Center)
                ]
                .align_y(Alignment::Center)
                .spacing(12),
            )
            .padding(18)
            .width(Length::Fill)
            .style(move |_| {
                let mut s = p.card();
                if selected {
                    s.border.color = p.accent;
                    s.border.width = 1.5;
                }
                s
            }),
        );
    }
    if app.book.hosts.is_empty() {
        list = list.push(card(
            column![
                icon(Kind::Computer, p.accent),
                title("Your first connection starts here", 24),
                subtitle("Save a host public key to add your computer.", p),
                action(
                    "Add a computer",
                    Some(Message::Navigate(Page::Add)),
                    p,
                    true
                )
            ]
            .spacing(18),
            p,
        ));
    }
    let detail: Element<'_, Message> = if let Some(host) =
        app.edit.selected.and_then(|i| app.book.hosts.get(i))
    {
        card(
            column![
                icon(Kind::Computer, p.accent),
                title(host.name.clone(), 23),
                subtitle(
                    if app.is_active_host(&host.public_key) {
                        status(app)
                    } else {
                        "Saved computer"
                    },
                    p
                ),
                rule::horizontal(1),
                subtitle("Host public key", p),
                text(desktop::short_key(&host.public_key)).size(13),
                action("Copy host key", Some(Message::CopyHost), p, false),
                Space::new().height(10),
                subtitle("REQUESTED STREAM", p),
                text(format!(
                    "{} × {} · {} FPS",
                    app.book.video.width, app.book.video.height, app.book.video.fps
                ))
                .size(14),
                subtitle(
                    format!("H.264 · up to {} Mbps", app.book.video.bitrate / 1_000_000),
                    p
                ),
                action(
                    "Connect",
                    (!app.busy()).then_some(Message::Connect),
                    p,
                    true
                ),
                action(
                    "Remove computer",
                    (!app.busy()).then_some(Message::Remove),
                    p,
                    false
                )
            ]
            .spacing(14),
            p,
        )
    } else {
        card(column![title("Made for your desktop",21),subtitle("Choose a saved computer to connect.",p),Space::new().height(12),subtitle("Your client key identifies this device. Allow this key on your host before connecting.",p)].spacing(14),p)
    };
    column![
        header,
        Space::new().height(12),
        row![
            container(list).width(Length::Fill),
            container(detail).width(270)
        ]
        .spacing(22)
    ]
    .spacing(14)
    .into()
}
fn add_host(app: &App, p: Palette) -> Element<'_, Message> {
    column![
        title("Add a computer", desktop::HEADING),
        subtitle("Give your host a name and paste its public key.", p),
        card(
            column![
                field(
                    "Computer name",
                    &app.edit.name,
                    "Studio PC",
                    Message::Name,
                    true
                ),
                field(
                    "Host public key",
                    &app.edit.key,
                    "Hex public key or npub",
                    Message::Key,
                    true
                ),
                row![
                    action("Cancel", Some(Message::Navigate(Page::Hosts)), p, false),
                    Space::new().width(Length::Fill),
                    action("Save computer", Some(Message::Add), p, true)
                ]
                .spacing(12)
            ]
            .spacing(22),
            p
        )
    ]
    .spacing(24)
    .into()
}
fn identity(app: &App, p: Palette) -> Element<'_, Message> {
    column![title("My identity",desktop::HEADING),subtitle("Pair this client with your host.",p),
        card(column![title("Your client public key",20),text(&app.public).size(15),subtitle("Add this public key to the host's permitted client setting. Keep the identity file on this device.",p),action("Copy client key",Some(Message::CopyKey),p,true)].spacing(20),p)
    ].spacing(24).into()
}
fn settings(app: &App, p: Palette) -> Element<'_, Message> {
    let enabled = !app.busy();
    let draft = &app.edit.network;
    let appearance = row![
        title("Appearance", 20),
        Space::new().width(Length::Fill),
        pick_list(
            Appearance::ALL,
            Some(app.book.appearance),
            Message::Appearance
        )
        .padding(10)
        .style(|theme, status| Palette::for_theme(theme).pick(status))
        .menu_style(|theme| Palette::for_theme(theme).menu())
    ]
    .align_y(Alignment::Center);
    let stream = row![
        field(
            "Width",
            &app.edit.video.width,
            "1920",
            Message::Width,
            enabled
        ),
        field(
            "Height",
            &app.edit.video.height,
            "1080",
            Message::Height,
            enabled
        ),
        field(
            "Frame rate",
            &app.edit.video.fps,
            "60",
            Message::Fps,
            enabled
        ),
        field(
            "Bitrate · Mbps",
            &app.edit.video.bitrate,
            "20",
            Message::Bitrate,
            enabled
        )
    ]
    .spacing(14);
    let route = desktop::ROUTES[draft.route.index()];
    let network = column![
        title("Network", 21),
        subtitle(
            "Direct preferred, with optional Cloudflare TURN fallback.",
            p
        ),
        row![
            text("Connection route").size(14),
            Space::new().width(Length::Fill),
            pick_list(desktop::ROUTES, Some(route), |s| Message::Route(s.into()))
                .padding(10)
                .style(|theme, status| Palette::for_theme(theme).pick(status))
                .menu_style(|theme| Palette::for_theme(theme).menu())
        ]
        .align_y(Alignment::Center),
        toggler(draft.enabled)
            .label(crate::network::ENABLE_LABEL)
            .on_toggle_maybe(enabled.then_some(Message::Turn)),
        field(
            crate::network::KEY_LABEL,
            &draft.key_id,
            "TURN Key ID",
            Message::KeyId,
            enabled
        ),
        column![
            text(crate::network::TOKEN_LABEL).size(13),
            text_input("Leave blank to keep your saved token", &draft.token)
                .secure(true)
                .style(|theme, status| Palette::for_theme(theme).input(status))
                .padding(12)
                .on_input_maybe(enabled.then_some(|s| Message::Token(zeroize::Zeroizing::new(s))))
        ]
        .spacing(8),
        row![
            field(
                crate::network::TTL_LABEL,
                &draft.ttl,
                "3600",
                Message::Ttl,
                enabled
            ),
            column![
                toggler(draft.cache)
                    .label(crate::network::CACHE_LABEL)
                    .on_toggle_maybe(enabled.then_some(Message::Cache)),
                toggler(draft.forget)
                    .label(crate::network::FORGET_LABEL)
                    .on_toggle_maybe(enabled.then_some(Message::Forget))
            ]
            .spacing(15)
        ]
        .spacing(18),
    ]
    .spacing(18);
    column![title("Settings",desktop::HEADING),subtitle("Choose your appearance and the stream requested on your next connection.",p),
        card(appearance,p),card(column![title("Stream",21),stream,subtitle("Session display controls change the host's active monitor after it grants permission.",p)].spacing(18),p),
        card(network,p),row![Space::new().width(Length::Fill),action("Save settings",enabled.then_some(Message::Save),p,true)]
    ].spacing(22).into()
}
fn diagnostics(app: &App, p: Palette) -> Element<'_, Message> {
    let metrics = if let Some(panel) = app.panel() {
        let report = panel.stats.lock().unwrap();
        let local = app
            .active
            .as_ref()
            .unwrap()
            .window
            .local
            .lock()
            .unwrap()
            .clone();
        crate::presentation::connection_stats(panel, report.as_ref(), &local)
    } else {
        "Connect to a computer to see live diagnostics.\n\nNetwork N/A\nCapture N/A\nEncode N/A\nDecode N/A\nPresent N/A".into()
    };
    column![
        title("Connection stats", desktop::HEADING),
        subtitle("Live observations from the host and this client.", p),
        card(text(metrics).size(15), p)
    ]
    .spacing(22)
    .into()
}
fn device<'a>(
    label: &'static str,
    content: Element<'a, Message>,
) -> iced::widget::Row<'a, Message> {
    row![
        text(label).size(14),
        Space::new().width(Length::Fill),
        content
    ]
    .align_y(Alignment::Center)
}
fn overlay(app: &App, p: Palette) -> Element<'_, Message> {
    let id = app.overlay.unwrap();
    let pill = row![
        mouse_area(
            container(row![icon(Kind::Computer, p.accent), text(status(app)).size(13)].spacing(9))
                .padding([9, 12])
        )
        .on_press(Message::Drag(id)),
        Space::new().width(Length::Fill),
        action("Settings", Some(Message::Expand), p, false),
        action("Stats", Some(Message::Stats), p, false),
        button(icon(Kind::Fullscreen, p.fg))
            .padding(11)
            .style(p.button(false, false))
            .on_press(Message::Fullscreen),
        button(
            text("Disconnect")
                .size(13)
                .color(iced::Color::from_rgb8(239, 111, 111))
        )
        .padding([11, 14])
        .style(p.button(false, false))
        .on_press(Message::Disconnect)
    ]
    .align_y(Alignment::Center)
    .spacing(3);
    let mut body = column![container(pill).padding(10).style(move |_| p.glass())].spacing(10);
    if app.expanded {
        if let Some(panel) = app.panel() {
            let state = panel.state();
            let stats = panel.stats.lock().unwrap().clone();
            let permissions = stats.as_ref().map_or([false; 3], |s| s.permissions);
            let input = desktop::INPUTS
                .iter()
                .find(|label| {
                    desktop::INPUTS
                        .iter()
                        .position(|v| v == *label)
                        .and_then(crate::presentation::input_mode)
                        == Some(state.input)
                })
                .copied()
                .unwrap_or("Off");
            let display = desktop::DISPLAYS
                .get(state.display as usize)
                .copied()
                .unwrap_or("Physical");
            let input_control: Element<'_, Message> = if permissions[0] {
                pick_list(desktop::INPUTS, Some(input), |s| Message::Input(s.into()))
                    .padding(10)
                    .style(|theme, status| Palette::for_theme(theme).pick(status))
                    .menu_style(|theme| Palette::for_theme(theme).menu())
                    .into()
            } else {
                text("Not permitted by host").size(13).color(p.muted).into()
            };
            let display_control: Element<'_, Message> = if permissions[2] {
                pick_list(desktop::DISPLAYS, Some(display), |s| {
                    Message::Display(s.into())
                })
                .padding(10)
                .style(|theme, status| Palette::for_theme(theme).pick(status))
                .menu_style(|theme| Palette::for_theme(theme).menu())
                .into()
            } else {
                text("Not permitted by host").size(13).color(p.muted).into()
            };
            let audio =
                toggler(state.audio).on_toggle_maybe(permissions[1].then_some(Message::Audio));
            let metrics = stats
                .as_ref()
                .map(crate::presentation::host_metrics)
                .unwrap_or_else(|| "Host telemetry N/A".into());
            body = body.push(
                container(
                    column![
                        title("Session controls", 18),
                        device("Keyboard and mouse", input_control),
                        device("Host audio", audio.into()),
                        device("Display", display_control),
                        rule::horizontal(1),
                        subtitle(metrics, p),
                    ]
                    .spacing(17),
                )
                .padding(22)
                .width(Length::Fill)
                .style(move |_| p.glass()),
            );
        }
    } else if app.stats {
        if let Some(panel) = app.panel() {
            let stats = panel.stats.lock().unwrap();
            let local = app
                .active
                .as_ref()
                .unwrap()
                .window
                .local
                .lock()
                .unwrap()
                .clone();
            let metrics = crate::presentation::connection_stats(panel, stats.as_ref(), &local);
            body = body.push(
                container(scrollable(text(metrics).size(13)).height(300))
                    .padding(20)
                    .width(Length::Fill)
                    .style(move |_| p.glass()),
            );
        }
    }
    container(body)
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}
