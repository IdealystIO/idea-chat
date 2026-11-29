//! The app's emails: idealyst components rendered to inline-styled HTML (with
//! a plain-text alternative) by the email backend, then sent through SES — or,
//! in development, printed to the log.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use chat_api::srv::Mail;
use idea_ui_mail::{Divider, Heading, Text};
use runtime_core::{
    component, external_link, text, ui, Color, Element, FontWeight, IntoElement, Length,
    Reactive, StyleApplication, StyleRules, StyleSheet, TextAlign, Tokenized,
};

/// The accent from the app's theme, so the button matches the app.
const ACCENT: &str = "#4A78D6";
const MUTED: &str = "#6B6B66";

/// Vertical space between letter rows, in px.
const ROW: f32 = 18.0;

/// Mail clients that ignore flexbox put a flex container's children side by
/// side, so the letter is built only from plain blocks: each row stacks on its
/// own and carries its own bottom margin.
fn styled(rules: StyleRules) -> StyleApplication {
    StyleApplication::new(Rc::new(StyleSheet::r#static(rules)))
}

fn px(v: f32) -> Tokenized<Length> {
    Tokenized::Literal(Length::Px(v))
}

fn css_color(s: &str) -> Tokenized<Color> {
    Tokenized::Literal(Color(s.to_string()))
}

fn pad_all(rules: &mut StyleRules, v: f32) {
    rules.padding_top = Some(px(v));
    rules.padding_bottom = Some(px(v));
    rules.padding_left = Some(px(v));
    rules.padding_right = Some(px(v));
}

fn radius_all(rules: &mut StyleRules, v: f32) {
    rules.border_top_left_radius = Some(px(v));
    rules.border_top_right_radius = Some(px(v));
    rules.border_bottom_left_radius = Some(px(v));
    rules.border_bottom_right_radius = Some(px(v));
}

/// A letter row: a block with a bottom margin (and optional centred content).
fn row(center: bool) -> StyleApplication {
    let rules = StyleRules {
        margin_bottom: Some(px(ROW)),
        text_align: Some(if center { TextAlign::Center } else { TextAlign::Left }),
        ..Default::default()
    };
    styled(rules)
}

/// The centred 520px card as a plain block: max-width plus auto margins,
/// which every client honours.
fn card() -> StyleApplication {
    let mut rules = StyleRules {
        background: Some(css_color("#FFFFFF")),
        width: Some(Tokenized::Literal(Length::Percent(100.0))),
        max_width: Some(px(520.0)),
        margin_left: Some(Tokenized::Literal(Length::Auto)),
        margin_right: Some(Tokenized::Literal(Length::Auto)),
        ..Default::default()
    };
    pad_all(&mut rules, 36.0);
    radius_all(&mut rules, 16.0);
    styled(rules)
}

/// The call-to-action as a padded, rounded anchor inside a centred block row.
#[component]
fn BlockButton(label: String, href: String) -> Element {
    let label = label.get();
    let href = href.get();
    let label_rules = StyleRules {
        color: Some(css_color("#FFFFFF")),
        font_weight: Some(FontWeight::SemiBold),
        font_size: Some(px(16.0)),
        ..Default::default()
    };
    let mut box_rules = StyleRules {
        background: Some(css_color(ACCENT)),
        ..Default::default()
    };
    box_rules.padding_top = Some(px(12.0));
    box_rules.padding_bottom = Some(px(12.0));
    box_rules.padding_left = Some(px(20.0));
    box_rules.padding_right = Some(px(20.0));
    radius_all(&mut box_rules, 8.0);
    external_link(
        href,
        vec![text(Reactive::Static(label)).with_style(styled(label_rules)).into_element()],
    )
    .with_style(styled(box_rules))
    .into_element()
}

/// How mail leaves the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Print each message, codes and links included, to stdout.
    Log,
    /// Send through the provider `email::configure`d at start.
    Send,
}

pub struct Mailer {
    pub delivery: Delivery,
    pub from: email::Mailbox,
}

/// One email: a heading, what happened, the code to type, a button that
/// does the same, and why they got it.
#[component]
fn Letter(
    heading: String,
    body: String,
    code: Option<String>,
    action: Option<String>,
    href: String,
    footer: String,
) -> Element {
    let heading = heading.get();
    let body = body.get();
    let code = code.get();
    let action = action.get();
    let href = href.get();
    let footer = footer.get();
    ui! {
        view(style = {
            let mut rules = StyleRules { background: Some(css_color("#F7F7F5")), ..Default::default() };
            pad_all(&mut rules, 24.0);
            styled(rules)
        }) {
            view(style = card()) {
                view(style = row(false)) { Text(content = "Idea Chat".to_string(), size = 14.0, color = ACCENT.to_string()) }
                view(style = row(false)) { Heading(content = heading, size = 22.0) }
                view(style = row(false)) { Text(content = body, size = 15.0) }
                if let Some(code) = code.clone() {
                    view(style = row(true)) { Heading(content = code, size = 32.0, center = true) }
                }
                if let Some(label) = action.clone() {
                    view(style = row(true)) { BlockButton(label = label, href = href.clone()) }
                }
                view(style = row(false)) { Divider() }
                Text(content = footer, size = 13.0, color = MUTED.to_string())
            }
        }
    }
}

fn compose(mail: Mail, from: email::Mailbox) -> email::Email {
    let (to, subject, heading, body, code, action, footer) = match mail {
        Mail::Verify { to, name, code, link } => (
            to,
            format!("{code} is your Idea Chat code"),
            format!("Welcome, {name}"),
            "Enter this code in Idea Chat to confirm your email address. It works for 15 minutes.".to_string(),
            Some(code),
            Some(("Confirm my email".to_string(), link)),
            "You're getting this because someone signed up for Idea Chat with this address. \
             If that wasn't you, ignore it — no account is made without this code."
                .to_string(),
        ),
        Mail::Reset { to, name, code, link } => (
            to,
            format!("{code} resets your Idea Chat password"),
            format!("Reset your password, {name}"),
            "Enter this code to choose a new password. It works for 15 minutes, and signs you out everywhere else."
                .to_string(),
            Some(code),
            Some(("Choose a new password".to_string(), link)),
            "If you didn't ask to reset your password, ignore this email; your password stays as it is.".to_string(),
        ),
        Mail::PasswordChanged { to, name } => (
            to,
            "Your Idea Chat password was changed".to_string(),
            format!("Password changed, {name}"),
            "Your password was just changed, and every other session was signed out.".to_string(),
            None,
            None,
            "If this wasn't you, reset your password straight away from the sign-in screen.".to_string(),
        ),
    };
    email::Email::to(to.as_str()).from(from).subject(subject).template(move || {
        let (action, href) = match action {
            Some((label, href)) => (Some(label), href),
            None => (None, String::new()),
        };
        ui! { Letter(heading = heading, body = body, code = code, action = action, href = href, footer = footer) }
    })
}

impl chat_api::srv::Mailer for Mailer {
    fn send(&self, mail: Mail) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        let email = compose(mail, self.from.clone());
        Box::pin(async move {
            match self.delivery {
                Delivery::Log => {
                    let to: Vec<&str> = email.to.iter().map(|m| m.address.as_str()).collect();
                    println!(
                        "[mail] to {} — {}\n{}\n[mail] end",
                        to.join(", "),
                        email.subject,
                        email.text.as_deref().unwrap_or("")
                    );
                    Ok(())
                }
                Delivery::Send => email::send(email).await.map(|_| ()).map_err(|e| e.to_string()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The letter must stack in clients that ignore flexbox, so its rendered
    /// HTML must have no flex layout at all: plain blocks with explicit
    /// spacing, in reading order.
    #[test]
    fn letter_renders_as_stacked_blocks_not_flex() {
        let from = email::Mailbox::new("noreply@ideachat.example");
        let email = compose(
            Mail::Verify {
                to: "sam@example.com".to_string(),
                name: "Sam".to_string(),
                code: "482190".to_string(),
                link: "https://ideachat.example/verify/482190".to_string(),
            },
            from,
        );
        let html = email.html.as_deref().expect("compose renders html");

        for forbidden in ["display:flex", "display: flex", "flex-direction", "gap:", "gap: "] {
            assert!(!html.contains(forbidden), "flex layout leaked into the letter: {forbidden}");
        }

        for part in ["Idea Chat", "Welcome, Sam", "Enter this code", "482190", "Confirm my email"] {
            assert!(html.contains(part), "missing {part} in: {html}");
        }

        // Reading order: label, heading, body, code, button.
        let at = |needle: &str| html.find(needle).unwrap();
        let order = [
            at("Idea Chat"),
            at("Welcome, Sam"),
            at("Enter this code"),
            at("482190"),
            at("Confirm my email"),
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "content out of order in: {html}");

        if std::env::var("LETTER_PREVIEW").is_ok() {
            std::fs::write("/root/letter-preview.html", html).expect("write preview");
        }
    }
}
