use std::{cell::Cell, rc::Rc};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Document, DomParser, Notification, NotificationPermission, Response, SupportedType};

fn notifications() -> bool {
    web_sys::window().is_some_and(|w| {
        js_sys::Reflect::has(w.as_ref(), &JsValue::from_str("Notification")).unwrap_or(false)
    })
}
fn notify_enabled() -> bool {
    notifications() && Notification::permission() == NotificationPermission::Granted
}
fn filter_diff(doc: &Document, select: &web_sys::HtmlSelectElement) -> Result<(), JsValue> {
    let files = doc.query_selector_all(".diff-file")?;
    let value = select.value();
    for i in 0..files.length() {
        if let Some(node) = files
            .item(i)
            .and_then(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        {
            node.set_hidden(!value.is_empty() && i.to_string() != value);
        }
    }
    Ok(())
}
async fn update(doc: &Document) -> Result<(), JsValue> {
    if doc.hidden() && !notify_enabled() {
        return Ok(());
    }
    let window = web_sys::window().unwrap();
    let url = window.location().href()?;
    let response = JsFuture::from(window.fetch_with_str(&url))
        .await?
        .dyn_into::<Response>()?;
    if !response.ok() {
        return Err("Unavailable".into());
    }
    let text = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .unwrap_or_default();
    // A response from a previous machine selection must never repaint the new one.
    if window.location().href()? != url {
        return Ok(());
    }
    let parsed = DomParser::new()?.parse_from_string(&text, SupportedType::TextHtml)?;
    if parsed.get_element_by_id("login").is_some() {
        window.location().replace("/")?;
        return Ok(());
    }
    for id in [
        "clock",
        "badge",
        "inbox",
        "notice",
        "capacity",
        "queue",
        "task-meta",
        "task-body",
        "stream",
        "changes",
        "devices",
        "events",
        "summary",
        "workspaces",
    ] {
        let (Some(old), Some(new)) = (doc.get_element_by_id(id), parsed.get_element_by_id(id))
        else {
            continue;
        };
        if let Some(stamp) = old.get_attribute("data-stamp")
            && new.get_attribute("data-stamp") == Some(stamp)
        {
            continue;
        }
        if old
            .query_selector("[data-edited], [aria-busy=true]")?
            .is_some()
        {
            continue;
        }
        let focused = doc.active_element().filter(|node| old.contains(Some(node)));
        let restore = focused
            .as_ref()
            .filter(|node| node.has_attribute("data-mesh"))
            .map(|node| node.id());
        if (focused.is_some() && restore.is_none())
            || old.query_selector("details[open]")?.is_some()
        {
            continue;
        }
        if let Some(reply) =
            old.query_selector("textarea[name=value], input[name=value]:not([type=hidden])")?
            && (reply
                .dyn_ref::<web_sys::HtmlTextAreaElement>()
                .is_some_and(|field| !field.value().is_empty())
                || reply
                    .dyn_ref::<web_sys::HtmlInputElement>()
                    .is_some_and(|field| !field.value().is_empty()))
            && old
                .query_selector("input[name=question]")?
                .and_then(|el| el.get_attribute("value"))
                == new
                    .query_selector("input[name=question]")?
                    .and_then(|el| el.get_attribute("value"))
        {
            continue;
        }
        if id == "notice"
            && old.get_attribute("data-latest") != new.get_attribute("data-latest")
            && new.has_attribute("data-latest")
            && notify_enabled()
        {
            let _ = Notification::new("Arzion · A task needs attention");
        }
        if old.inner_html() != new.inner_html()
            || old.get_attribute("data-latest") != new.get_attribute("data-latest")
        {
            let region = old
                .query_selector(".points, .diff-scroll")?
                .map(|v| (v.scroll_top(), v.scroll_left()));
            let selected = old
                .query_selector("#diff-files")?
                .and_then(|v| v.dyn_into::<web_sys::HtmlSelectElement>().ok())
                .map(|s| s.value());
            let scroll = old.query_selector("pre")?;
            let top = scroll.as_ref().map(|el| el.scroll_top()).unwrap_or(0);
            let tail = scroll
                .as_ref()
                .is_none_or(|el| el.scroll_top() + el.client_height() + 24 >= el.scroll_height());
            old.set_inner_html(&new.inner_html());
            if let Some(value) = selected
                && let Some(menu) = old
                    .query_selector("#diff-files")?
                    .and_then(|v| v.dyn_into::<web_sys::HtmlSelectElement>().ok())
            {
                menu.set_value(&value);
                if menu.selected_index() < 0 {
                    menu.set_selected_index(0);
                }
                filter_diff(doc, &menu)?;
            }
            if let Some((y, x)) = region
                && let Some(el) = old.query_selector(".points, .diff-scroll")?
            {
                el.set_scroll_top(y);
                el.set_scroll_left(x);
            }
            if let Some(stamp) = new.get_attribute("data-stamp") {
                old.set_attribute("data-stamp", &stamp)?;
            }
            if let Some(id) = restore
                && let Some(node) = doc.get_element_by_id(&id)
                && let Ok(target) = node.dyn_into::<web_sys::HtmlElement>()
            {
                let options = web_sys::FocusOptions::new();
                options.set_prevent_scroll(true);
                let _ = target.focus_with_options(&options);
            }
            if let Some(newest) = new.get_attribute("data-latest") {
                old.set_attribute("data-latest", &newest)?
            } else {
                old.remove_attribute("data-latest")?;
            }
            if let Some(el) = old.query_selector("pre")? {
                el.set_scroll_top(if tail { el.scroll_height() } else { top });
            }
        }
    }
    Ok(())
}
fn close_menus(doc: &Document, target: Option<&web_sys::Element>) {
    for selector in ["details.mobile[open]", "details.alerts[open]"] {
        if let Ok(Some(menu)) = doc.query_selector(selector)
            && target.is_none_or(|el| !menu.contains(Some(el)))
        {
            let _ = menu.remove_attribute("open");
            if target.is_none()
                && let Ok(Some(el)) = menu.query_selector("summary")
                && let Ok(summary) = el.dyn_into::<web_sys::HtmlElement>()
            {
                let _ = summary.focus();
            }
        }
    }
}
fn refresh_page(doc: Document, busy: Option<Rc<Cell<bool>>>) {
    spawn_local(async move {
        let current = update(&doc).await.is_ok();
        if let Some(status) = doc.get_element_by_id("connection") {
            status.set_text_content(Some(if current { "Live" } else { "Reconnecting…" }));
            if current {
                let _ = status.remove_attribute("data-lost");
            } else {
                let _ = status.set_attribute("data-lost", "");
            }
        }
        if let Some(flag) = busy {
            flag.set(false);
        }
    });
}
fn navigation(doc: &Document) -> Result<(), JsValue> {
    let d = doc.clone();
    let click =
        Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |event: web_sys::MouseEvent| {
            let Some(el) = event
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            else {
                return;
            };
            close_menus(&d, Some(&el));
            if event.button() != 0
                || event.meta_key()
                || event.ctrl_key()
                || event.shift_key()
                || event.alt_key()
            {
                return;
            }
            if let Ok(Some(btn)) = el.closest("[data-note-path]") {
                event.prevent_default();
                if let (Some(path), Some(line), Some(file), Some(number), Some(text)) = (
                    btn.get_attribute("data-note-path"),
                    btn.get_attribute("data-note-line"),
                    d.get_element_by_id("note-path"),
                    d.get_element_by_id("note-line"),
                    d.get_element_by_id("note-text"),
                ) && let (Ok(file), Ok(number), Ok(text)) = (
                    file.dyn_into::<web_sys::HtmlSelectElement>(),
                    number.dyn_into::<web_sys::HtmlInputElement>(),
                    text.dyn_into::<web_sys::HtmlTextAreaElement>(),
                ) {
                    file.set_value(&path);
                    if file.value() == path {
                        number.set_value(&line)
                    } else {
                        number.set_value("")
                    }
                    if let Ok(Some(form)) = text.closest("form") {
                        let _ = form.set_attribute("data-edited", "");
                    }
                    let _ = text.focus();
                }
                return;
            }
            let Ok(Some(link)) = el.closest("a[data-mesh]") else {
                return;
            };
            let Some(href) = link
                .get_attribute("href")
                .filter(|s| s.starts_with("/?page="))
            else {
                return;
            };
            let Some(window) = web_sys::window() else {
                return;
            };
            if let Ok(history) = window.history()
                && history
                    .replace_state_with_url(&JsValue::NULL, "", Some(&href))
                    .is_ok()
            {
                event.prevent_default();
                refresh_page(d.clone(), None);
            }
        });
    doc.add_event_listener_with_callback("click", click.as_ref().unchecked_ref())?;
    click.forget();
    let d = doc.clone();
    let keys =
        Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
            if event.key() == "Escape" {
                close_menus(&d, None);
            }
        });
    doc.add_event_listener_with_callback("keydown", keys.as_ref().unchecked_ref())?;
    keys.forget();
    Ok(())
}
// Let the server validate the original form. Keep its fields in place on
// failure, never retry an unconfirmed POST, and retain the native fallback.
async fn submit_form(
    path: &str,
    body: web_sys::UrlSearchParams,
) -> Result<Option<String>, JsValue> {
    let window = web_sys::window().unwrap();
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body_opt_url_search_params(Some(&body));
    let response = JsFuture::from(window.fetch_with_str_and_init(path, &init))
        .await?
        .dyn_into::<Response>()?;
    if response.ok() && response.redirected() {
        window.location().assign(&response.url())?;
        Ok(None)
    } else if response.status() == 403 {
        Ok(Some(
            "Access denied. Check your permissions or sign in again in another tab.".into(),
        ))
    } else if (400..500).contains(&response.status()) {
        let message = JsFuture::from(response.text()?)
            .await?
            .as_string()
            .unwrap_or_default();
        Ok(Some(if message.trim().is_empty() {
            "Check the form values and try again.".into()
        } else {
            message.chars().take(512).collect()
        }))
    } else {
        Err("No confirmation".into())
    }
}
fn forms(doc: &Document) -> Result<(), JsValue> {
    let target_doc = doc.clone();
    let filter = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
        let Some(select) = event
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok())
        else {
            return;
        };
        if select.id() == "diff-files" {
            let _ = filter_diff(&target_doc, &select);
            if let Ok(Some(scroller)) = target_doc.query_selector(".diff-scroll") {
                scroller.set_scroll_top(0);
                scroller.set_scroll_left(0);
            }
        } else if select.name() == "reference"
            && let Ok(Some(form)) = select.closest("form")
            && let Ok(Some(dirty)) = form.query_selector("input[name=dirty]")
            && let Ok(dirty) = dirty.dyn_into::<web_sys::HtmlInputElement>()
        {
            let on_branch = !select.value().ends_with(':');
            if on_branch {
                dirty.set_checked(false);
            }
            dirty.set_disabled(on_branch);
        } else if select.name() == "project"
            && let Some(el) = target_doc.get_element_by_id("quick-source")
        {
            let paired = select.value().contains(':');
            if paired {
                let _ = el.remove_attribute("hidden");
            } else {
                let _ = el.set_attribute("hidden", "");
            }
        }
    });
    doc.add_event_listener_with_callback("change", filter.as_ref().unchecked_ref())?;
    filter.forget();
    let edit = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
        if let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            && let Ok(Some(form)) = target.closest("form.op,form.note-form")
        {
            let _ = form.set_attribute("data-edited", "");
        }
    });
    doc.add_event_listener_with_callback("input", edit.as_ref().unchecked_ref())?;
    edit.forget();
    let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
        let Some(form) = event
            .target()
            .and_then(|el| el.dyn_into::<web_sys::HtmlFormElement>().ok())
        else {
            return;
        };
        let Some(path) = form
            .get_attribute("action")
            .filter(|v| matches!(v.as_str(), "/new" | "/settings" | "/workspace" | "/action"))
        else {
            return;
        };
        let Ok(Some(feedback)) = form.query_selector(".feedback") else {
            return;
        };
        if form.has_attribute("aria-busy") {
            event.prevent_default();
            return;
        }
        let Ok(fields) = web_sys::FormData::new_with_form(&form) else {
            return;
        };
        let Ok(body) = web_sys::UrlSearchParams::new_with_str_sequence_sequence(&fields) else {
            return;
        };
        event.prevent_default();
        let _ = form.set_attribute("aria-busy", "true");
        feedback.set_text_content(None);
        spawn_local(async move {
            let message=match submit_form(&path,body).await{
                Ok(None)=>return,
                Ok(Some(msg))=>msg,
                Err(_)=>"Arzion Core did not confirm the change. Check the current state before submitting again.".into(),
            };
            let _ = form.remove_attribute("aria-busy");
            feedback.set_text_content(Some(&message));
            feedback.scroll_into_view_with_bool(false);
        });
    });
    doc.add_event_listener_with_callback("submit", listener.as_ref().unchecked_ref())?;
    listener.forget();
    Ok(())
}
fn sign_in(doc: &Document) -> Result<(), JsValue> {
    let window = web_sys::window().unwrap();
    // The fragment is never sent to the web server or carried in a referer.
    let fragment = window.location().hash()?;
    if let Some(value) = fragment.strip_prefix("#connect=") {
        window
            .history()?
            .replace_state_with_url(&JsValue::NULL, "", Some("/"))?;
        if value.len() == 64
            && value.bytes().all(|v| v.is_ascii_hexdigit())
            && let Some(input) = doc.query_selector("#login input[name=key]")?
        {
            let input = input.dyn_into::<web_sys::HtmlInputElement>()?;
            input.set_value(value);
            if let Some(form) = input.form() {
                form.submit()?;
            }
            return Ok(());
        }
    }
    Ok(())
}

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    let window = web_sys::window().unwrap();
    let doc = window.document().unwrap();
    sign_in(&doc)?;
    if doc.get_element_by_id("login").is_some() {
        // A browser may reuse an existing sign-in tab and change only its fragment.
        let handler = Closure::<dyn FnMut()>::new(move || {
            let _ = sign_in(&doc);
        });
        window.add_event_listener_with_callback("hashchange", handler.as_ref().unchecked_ref())?;
        handler.forget();
        return Ok(());
    }
    navigation(&doc)?;
    forms(&doc)?;
    if let Some(button) = doc.get_element_by_id("notify") {
        if !notifications() {
            button.set_text_content(Some("Notifications are unavailable in this browser"));
            button.set_attribute("disabled", "")?;
        } else {
            if notify_enabled() {
                button.set_text_content(Some("Notifications on"));
            }

            let b = button.clone();
            let action = Closure::<dyn FnMut()>::new(move || {
                let b = b.clone();
                if let Ok(promise) = Notification::request_permission() {
                    spawn_local(async move {
                        let _ = JsFuture::from(promise).await;
                        b.set_text_content(Some(
                            if Notification::permission() == NotificationPermission::Granted {
                                "Notifications on"
                            } else {
                                "Notifications blocked"
                            },
                        ));
                    });
                }
            });
            button.add_event_listener_with_callback("click", action.as_ref().unchecked_ref())?;
            action.forget();
        }
    }
    if doc.get_element_by_id("connection").is_none() {
        return Ok(());
    }
    let busy = Rc::new(Cell::new(false));
    let dirty = Rc::new(Cell::new(false));
    let stream = web_sys::EventSource::new("/v1/stream").ok();
    if let Some(source) = &stream {
        let pending = dirty.clone();
        let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |_| pending.set(true));
        source.set_onmessage(Some(listener.as_ref().unchecked_ref()));
        listener.forget();
    }
    let mut ticks = 0;
    let refresh = Closure::<dyn FnMut()>::new(move || {
        ticks += 1;
        let interval = if stream
            .as_ref()
            .is_some_and(|s| s.ready_state() == web_sys::EventSource::OPEN)
        {
            5
        } else {
            4
        };
        if busy.get() || (!dirty.get() && ticks < interval) {
            return;
        }
        ticks = 0;
        dirty.set(false);
        busy.set(true);
        refresh_page(doc.clone(), Some(busy.clone()));
    });
    window.set_interval_with_callback_and_timeout_and_arguments_0(
        refresh.as_ref().unchecked_ref(),
        650,
    )?;
    refresh.forget();
    Ok(())
}
