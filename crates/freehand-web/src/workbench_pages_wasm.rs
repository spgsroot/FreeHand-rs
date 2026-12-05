//! The workbench pages that read one payload and draw it: Usage, Workspaces, Trash, Health, Preview,
//! Context and Limits. Files, Git, Skills and connections have their own modules.
//!
//! The page's HTTP helper and its dialogs come in through `transport`; every choice about what to show
//! and which request to send is made here.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Date, Function, Reflect};
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Document, Element, HtmlElement, MouseEvent};

use crate::workbench_dom::{
    Listeners, actions, active, api, api_await, await_promise, button, call_args, call0, call1,
    call2, call3, card, disclosure, document, element, field, focus, heading, icon, icon_button,
    input_box, money, once_click, once_event, panel_empty, query, segment, select_box, set_timeout,
    set_value, short_path, size, text as text_node, toggle, tr, unit, value_of, window,
};

fn str_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn num_of(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn bool_of(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn items(data: &Value) -> &[Value] {
    data.get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn call1_string(transport: &JsValue, name: &str, argument: &str) -> String {
    call1(transport, name, &JsValue::from_str(argument))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

fn home(transport: &JsValue) -> String {
    call0(transport, "home")
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

fn page_open(transport: &JsValue, key: &str) {
    let _ = call1(transport, "openPage", &JsValue::from_str(key));
}

fn toast(transport: &JsValue, words: &str) {
    let _ = call1(transport, "toast", &JsValue::from_str(words));
}

// ---- Usage ----------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Bucket {
    key: String,
    label: String,
    cost: f64,
    total: f64,
}

fn day_key(seconds: f64) -> String {
    Date::new(&JsValue::from_f64(seconds * 1000.0))
        .to_date_string()
        .into()
}

fn month_key(seconds: f64) -> String {
    let date = Date::new(&JsValue::from_f64(seconds * 1000.0));
    format!("{}-{}", date.get_full_year(), date.get_month())
}

fn local_label(seconds: f64, by_month: bool, chinese: bool) -> String {
    let date = Date::new(&JsValue::from_f64(seconds * 1000.0));
    let options = js_sys::Object::new();
    let _ = Reflect::set(
        &options,
        &JsValue::from_str("month"),
        &JsValue::from_str("short"),
    );
    if !by_month {
        let _ = Reflect::set(
            &options,
            &JsValue::from_str("day"),
            &JsValue::from_str("numeric"),
        );
    }
    let locale = if chinese { "zh-CN" } else { "en" };
    date.to_locale_date_string(locale, &options).into()
}

fn since(now: &Date, period: &str, previous: bool) -> f64 {
    let year = now.get_full_year();
    let month = now.get_month() as i32;
    let back = i32::from(previous);
    let (year, month, day) = match period {
        "year" => (year - u32::from(previous), 0, 1),
        "month" => (year, month - back, 1),
        _ => (year, month, now.get_date() as i32 - 7 * (back + 1)),
    };
    Date::new_with_year_month_day(year, month, day).get_time() / 1000.0
}

fn usage_buckets(found: &[Value], period: &str, chinese: bool, now: &Date) -> Vec<Bucket> {
    let by_month = period == "year";
    let mut buckets = Vec::new();
    if by_month {
        for month in 0..12 {
            let date = Date::new_with_year_month_day(now.get_full_year(), month, 1);
            let seconds = date.get_time() / 1000.0;
            buckets.push(Bucket {
                key: month_key(seconds),
                label: local_label(seconds, true, chinese),
                cost: 0.0,
                total: 0.0,
            });
        }
    } else {
        let days = if period == "week" {
            7
        } else {
            now.get_date() as i32
        };
        for back in (0..days).rev() {
            let date = Date::new_with_year_month_day(
                now.get_full_year(),
                now.get_month() as i32,
                now.get_date() as i32 - back,
            );
            let seconds = date.get_time() / 1000.0;
            buckets.push(Bucket {
                key: day_key(seconds),
                label: local_label(seconds, false, chinese),
                cost: 0.0,
                total: 0.0,
            });
        }
    }
    let by_key: Vec<String> = buckets.iter().map(|bucket| bucket.key.clone()).collect();
    for session in found {
        let updated = num_of(session, "updated");
        let key = if by_month {
            month_key(updated)
        } else {
            day_key(updated)
        };
        if let Some(index) = by_key.iter().position(|candidate| *candidate == key) {
            buckets[index].cost += num_of(session, "cost");
        }
    }
    let mut sum = 0.0;
    for bucket in &mut buckets {
        sum += bucket.cost;
        bucket.total = sum;
    }
    buckets
}

fn percent(value: f64) -> String {
    format!("{value}%")
}

/// One rising line of what was spent by each day (each month for the year).
fn usage_chart(
    document: &Document,
    found: &[Value],
    period: &str,
    chinese: bool,
    listeners: &mut Listeners,
    now: &Date,
) -> Element {
    let buckets = usage_buckets(found, period, chinese, now);
    let count = buckets.len().max(1);
    let top = buckets
        .iter()
        .map(|bucket| bucket.cost)
        .fold(0.01_f64, f64::max);
    let chart = element(document, "div", "usage-chart");
    let _ = chart.set_attribute("role", "img");
    let _ = chart.set_attribute(
        "aria-label",
        &tr(chinese, "Estimated cost over time", "预估费用随时间变化"),
    );
    let plot = element(document, "div", "plot");
    let hits = element(document, "div", "hits");
    let tip = element(document, "div", "usage-tip");
    let heights: Vec<f64> = buckets
        .iter()
        .map(|bucket| {
            if bucket.cost > 0.0 {
                bucket.cost / top * 100.0
            } else {
                0.0
            }
        })
        .collect();
    let slots: Rc<RefCell<Vec<Element>>> = Rc::new(RefCell::new(Vec::new()));
    for (index, _bucket) in buckets.iter().enumerate() {
        let slot = element(document, "div", "");
        if heights[index] > 0.0 {
            let bar = element(document, "div", "bar");
            if let Some(style) = bar.dyn_ref::<HtmlElement>().map(HtmlElement::style) {
                let _ = style.set_property("height", &percent(heights[index]));
                let _ =
                    style.set_property("animation-delay", &format!("{}ms", (index * 12).min(300)));
            }
            let _ = slot.append_child(&bar);
        } else {
            slot.set_class_name("none");
        }
        slots.borrow_mut().push(slot.clone());
        let slots_next = slots.clone();
        let chart_next = chart.clone();
        let tip_next = tip.clone();
        let buckets_next = buckets.clone();
        let heights_next = heights.clone();
        let document_next = document.clone();
        let slot_index = index;
        listeners
            .event(&slot, "mouseenter", move |_| {
                for (index, child) in slots_next.borrow().iter().enumerate() {
                    child
                        .class_list()
                        .toggle_with_force("on", index == slot_index)
                        .ok();
                }
                let at = (slot_index as f64 + 0.5) / count as f64 * 100.0;
                let _ = tip_next.set_attribute(
                    "style",
                    &format!(
                        "left:{}%;bottom:calc({}% + 12px);transform:translateX({}%)",
                        at, heights_next[index], -at
                    ),
                );
                tip_next.replace_children_with_node_0();
                let _ = tip_next.append_child(&text_node(
                    &document_next,
                    "span",
                    "",
                    &buckets_next[slot_index].label,
                ));
                let _ = tip_next.append_child(&text_node(
                    &document_next,
                    "b",
                    "",
                    &money(buckets_next[slot_index].cost),
                ));
                let _ = tip_next.append_child(&text_node(
                    &document_next,
                    "span",
                    "",
                    &tr(
                        chinese,
                        &format!("{} to date", money(buckets_next[slot_index].total)),
                        &format!("累计 {}", money(buckets_next[slot_index].total)),
                    ),
                ));
                let _ = chart_next.class_list().add_1("reading");
            })
            .ok();
        let _ = hits.append_child(&slot);
    }
    let chart_leave = chart.clone();
    let slots_leave = slots.clone();
    listeners
        .event(&hits, "mouseleave", move |_| {
            let _ = chart_leave.class_list().remove_1("reading");
            for slot in slots_leave.borrow().iter() {
                let _ = slot.class_list().remove_1("on");
            }
        })
        .ok();
    let _ = plot.append_child(&hits);
    let _ = plot.append_child(&tip);
    let axis = element(document, "div", "axis");
    let indexes: Vec<usize> = if count > 2 {
        vec![0, (count - 1) / 2, count - 1]
    } else {
        (0..count).collect()
    };
    for index in indexes {
        let at = (index as f64 + 0.5) / count as f64 * 100.0;
        let label = element(document, "span", "");
        label.set_text_content(Some(&buckets[index].label));
        let _ = label.set_attribute(
            "style",
            &format!("left:{}%;transform:translateX({}%)", at, -at),
        );
        let _ = axis.append_child(&label);
    }
    let _ = chart.append_child(&plot);
    let _ = chart.append_child(&axis);
    chart
}

const SPECTRUM: [&str; 8] = [
    "#ffc42e", "#ff8a2a", "#ff4a4a", "#ff4d8d", "#d43dd0", "#7a4dff", "#3a78ff", "#22c3f3",
];

fn hue(t: f64) -> String {
    let x = (t.clamp(0.0, 1.0)) * (SPECTRUM.len() - 1) as f64;
    let index = (x.floor() as usize).min(SPECTRUM.len() - 2);
    let from = rgb(SPECTRUM[index]);
    let to = rgb(SPECTRUM[index + 1]);
    let blend: Vec<i64> = from
        .iter()
        .zip(to.iter())
        .map(|(from, to)| {
            (*from as f64 + (*to as f64 - *from as f64) * (x - index as f64)).round() as i64
        })
        .collect();
    format!("rgb({} {} {})", blend[0], blend[1], blend[2])
}

fn rgb(hex: &str) -> [i64; 3] {
    let byte = |at: usize| i64::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0);
    [byte(1), byte(3), byte(5)]
}

struct Ring {
    paint: Element,
    middle: Element,
    box_: Element,
    lines: Vec<(Element, u64, String)>,
    spans: Vec<Option<(f64, f64)>>,
    total: f64,
    count: usize,
    picked: Option<usize>,
    chinese: bool,
}

fn ring_draw(ring: &Ring, picked: Option<usize>) {
    let parts = ring.spans.iter().filter(|span| span.is_some()).count();
    let gap = if parts > 1 { 2.5 } else { 0.0 };
    let mut stops: Vec<String> = Vec::new();
    for (index, span) in ring.spans.iter().enumerate() {
        let Some((start, end)) = span else {
            continue;
        };
        let (start, end) = (start * 360.0, end * 360.0);
        let from = start + gap / 2.0;
        let to = (end - gap / 2.0).max(from);
        let shade = |color: String| {
            if picked.is_none() || picked == Some(index) {
                color
            } else {
                format!("color-mix(in srgb, {color} 22%, transparent)")
            }
        };
        stops.push(format!("transparent {start}deg {from}deg"));
        let mut degree = from;
        while degree < to {
            stops.push(format!("{} {}deg", shade(hue(degree / 360.0)), degree));
            degree += 12.0;
        }
        stops.push(format!("{} {}deg", shade(hue(to / 360.0)), to));
        stops.push(format!("transparent {to}deg {end}deg"));
    }
    let background = if stops.is_empty() {
        "var(--fill)".to_owned()
    } else {
        format!("conic-gradient({})", stops.join(", "))
    };
    if let Some(style) = ring.paint.dyn_ref::<HtmlElement>().map(HtmlElement::style) {
        let _ = style.set_property("background", &background);
    }
}

fn ring_whole(ring: &Ring) {
    ring.middle.replace_children_with_node_0();
    let big = text_node(
        &ring.middle.owner_document().expect("a document"),
        "b",
        "",
        &money(ring.total),
    );
    let _ = ring.middle.append_child(&big);
    let words = if ring.count == 1 {
        tr(ring.chinese, "1 model", "1 个模型")
    } else {
        tr(
            ring.chinese,
            &format!("{} models", ring.count),
            &format!("{} 个模型", ring.count),
        )
    };
    let _ = ring.middle.append_child(&text_node(
        &ring.middle.owner_document().expect("a document"),
        "span",
        "",
        &words,
    ));
}

fn ring_pick(ring: &mut Ring, picked: Option<usize>) {
    if ring.picked == picked {
        return;
    }
    ring.picked = picked;
    let _ = ring
        .box_
        .class_list()
        .toggle_with_force("reading", picked.is_some());
    for (index, (line, _, _)) in ring.lines.iter().enumerate() {
        let _ = line
            .class_list()
            .toggle_with_force("on", picked == Some(index));
    }
    ring_draw(ring, picked);
    if let Some(index) = picked.filter(|index| ring.lines[*index].1 > 0) {
        let document = ring.middle.owner_document().expect("a document");
        ring.middle.replace_children_with_node_0();
        let _ = ring.middle.append_child(&text_node(
            &document,
            "b",
            "",
            &format!("{}%", ring.lines[index].1),
        ));
        let _ = ring
            .middle
            .append_child(&text_node(&document, "span", "", &ring.lines[index].2));
        return;
    }
    ring_whole(ring);
}

fn model_ring(
    document: &Document,
    transport: &JsValue,
    models: &[(String, f64, bool, usize)],
    cost: f64,
    chinese: bool,
    listeners: &mut Listeners,
) -> Element {
    let box_ = element(document, "div", "usage-models");
    let figure = element(document, "div", "usage-ring");
    let legend = element(document, "div", "usage-legend");
    let paint = element(document, "div", "paint");
    let middle = element(document, "div", "middle");
    let mut ranked = models.to_vec();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut spans = Vec::new();
    let mut at = 0.0;
    for (_, model_cost, _, _) in &ranked {
        let part = if cost > 0.0 { model_cost / cost } else { 0.0 };
        spans.push((part > 0.0).then_some((at, at + part)));
        at += part;
    }
    let names: Vec<String> = ranked
        .iter()
        .map(|(name, _, _, _)| {
            let label = call1_string(transport, "modelLabel", name);
            if label.is_empty() {
                "Unknown model".to_owned()
            } else {
                label
            }
        })
        .collect();
    let mut lines: Vec<(Element, u64, String)> = Vec::new();
    for (index, (name, model_cost, priced, count)) in ranked.iter().enumerate() {
        let shown = names[index].clone();
        let twin = names
            .iter()
            .filter(|candidate| **candidate == shown)
            .count()
            > 1;
        let share = if cost > 0.0 && *model_cost > 0.0 {
            ((model_cost / cost * 100.0).round() as u64).max(1)
        } else {
            0
        };
        let line = element(document, "div", "usage-model");
        let what = element(document, "div", "what");
        let dot = element(document, "span", "dot");
        if let Some(style) = dot.dyn_ref::<HtmlElement>().map(HtmlElement::style) {
            if let Some((start, end)) = spans[index] {
                let _ = style.set_property("background", &hue((start + end) / 2.0));
            } else {
                let _ = style.set_property("background", "var(--fill-strong)");
            }
        }
        let _ = what.append_child(&text_node(document, "b", "", &shown));
        let detail = [
            if twin { name.clone() } else { String::new() },
            tr(
                chinese,
                &format!(
                    "{} conversation{}",
                    count,
                    if *count == 1 { "" } else { "s" }
                ),
                &format!("{} 个会话", count),
            ),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let _ = what.append_child(&text_node(document, "span", "", &detail));
        let _ = line.append_child(&dot);
        let _ = line.append_child(&what);
        let _ = line.append_child(&text_node(
            document,
            "span",
            "share",
            &if share > 0 {
                format!("{share}%")
            } else {
                String::new()
            },
        ));
        let amount = if *model_cost > 0.0 || *priced {
            money(*model_cost)
        } else {
            tr(chinese, "No price", "无价格")
        };
        let _ = line.append_child(&text_node(document, "span", "amount", &amount));
        let _ = line.set_attribute("title", name);
        let _ = legend.append_child(&line);
        lines.push((line, share, shown));
    }
    let state = Rc::new(RefCell::new(Ring {
        paint: paint.clone(),
        middle: middle.clone(),
        box_: box_.clone(),
        lines: lines.clone(),
        spans,
        total: cost,
        count: ranked.len(),
        picked: None,
        chinese,
    }));
    for (index, (line, _, _)) in lines.iter().enumerate() {
        let state_pick = state.clone();
        listeners
            .event(line, "mouseenter", move |_| {
                ring_pick(&mut state_pick.borrow_mut(), Some(index));
            })
            .ok();
    }
    {
        let state_leave = state.clone();
        listeners
            .event(&box_, "mouseleave", move |_| {
                ring_pick(&mut state_leave.borrow_mut(), None);
            })
            .ok();
    }
    {
        let state_move = state.clone();
        let figure_move = figure.clone();
        listeners
            .event(&figure, "mousemove", move |event| {
                let Some(event) = event.dyn_ref::<MouseEvent>() else {
                    return;
                };
                let rect = figure_move.get_bounding_client_rect();
                let x = f64::from(event.client_x()) - rect.left() - rect.width() / 2.0;
                let y = f64::from(event.client_y()) - rect.top() - rect.height() / 2.0;
                let far = (x * x + y * y).sqrt() / (rect.width() / 2.0);
                let t = ((x.atan2(-y) / (2.0 * std::f64::consts::PI)) + 1.0) % 1.0;
                let ring = state_move.borrow();
                let found = if far > 0.72 && far <= 1.0 {
                    ring.spans
                        .iter()
                        .position(|span| span.is_some_and(|(start, end)| t >= start && t < end))
                } else {
                    None
                };
                drop(ring);
                ring_pick(&mut state_move.borrow_mut(), found);
            })
            .ok();
    }
    ring_draw(&state.borrow(), None);
    ring_whole(&state.borrow());
    let _ = figure.append_child(&paint);
    let _ = figure.append_child(&middle);
    let _ = box_.append_child(&figure);
    let _ = box_.append_child(&legend);
    box_
}

/// `$1,234.50`, or `<$0.01`.
fn money_grouped(amount: f64) -> String {
    let amount = if amount == 0.0 { 0.0 } else { amount };
    if amount > 0.0 && amount < 0.01 {
        return "<$0.01".to_owned();
    }
    let rounded = format!("{:.2}", amount);
    let (whole, cents) = rounded.split_once('.').unwrap_or((&rounded, "00"));
    let mut grouped = String::new();
    for (index, character) in whole.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(character);
    }
    format!("${}.{}", grouped.chars().rev().collect::<String>(), cents)
}

fn tokens_short(value: u64) -> String {
    if value >= 1_000_000_000 {
        format!("{:.1}B", value as f64 / 1e9)
    } else if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1e6)
    } else if value >= 1_000 {
        format!("{}K", value / 1_000)
    } else {
        value.to_string()
    }
}

struct UsageInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    data: Value,
    period: String,
    result: Element,
    listeners: Listeners,
}

impl UsageInner {
    fn draw(this: &Rc<RefCell<UsageInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let periods: Vec<(String, String, Option<String>)> = vec![
            ("week".to_owned(), tr(inner.chinese, "7 days", "7 天"), None),
            (
                "month".to_owned(),
                tr(inner.chinese, "This month", "本月"),
                None,
            ),
            (
                "year".to_owned(),
                tr(inner.chinese, "This year", "本年"),
                None,
            ),
        ];
        let transport = inner.transport.clone();
        let current_period = inner.period.clone();
        let period_bar = segment(
            &transport,
            &document,
            &periods,
            &current_period,
            "data-period",
            &mut inner.listeners,
            |_| {},
        );
        let _ = period_bar.set_attribute("role", "group");
        let _ = period_bar.set_attribute("aria-label", &tr(inner.chinese, "Period", "时间范围"));
        let Ok(period_buttons) = period_bar.query_selector_all("button") else {
            return;
        };
        for index in 0..period_buttons.length() {
            let Some(child) = period_buttons.item(index) else {
                continue;
            };
            let value = match index {
                0 => "week",
                1 => "month",
                _ => "year",
            }
            .to_owned();
            let page = this.clone();
            once_click(&child.unchecked_into::<Element>(), move || {
                page.borrow_mut().period = value.clone();
                UsageInner::draw(&page);
            });
        }
        let period = inner.period.clone();
        let chinese = inner.chinese;
        let now = Date::new_0();
        let from = since(&now, &period, false);
        let found: Vec<Value> = items(&inner.data)
            .iter()
            .filter(|session| num_of(session, "updated") >= from)
            .cloned()
            .collect();
        let cost: f64 = found.iter().map(|session| num_of(session, "cost")).sum();
        let mut change: Option<f64> = None;
        {
            let start = since(&now, &period, true);
            let stop = if period == "week" {
                from
            } else {
                start + (now.get_time() / 1000.0 - from)
            };
            let earlier: f64 = items(&inner.data)
                .iter()
                .filter(|session| {
                    let updated = num_of(session, "updated");
                    updated >= start && updated < stop
                })
                .map(|session| num_of(session, "cost"))
                .sum();
            if earlier > 0.0 {
                change = Some(cost / earlier - 1.0);
            }
        }
        let overview = element(&document, "div", "usage-overview");
        let head = element(&document, "div", "usage-head");
        let total = element(&document, "div", "usage-total");
        let _ = total.append_child(&text_node(
            &document,
            "span",
            "label",
            &match period.as_str() {
                "month" => tr(chinese, "Spent this month", "本月花费"),
                "year" => tr(chinese, "Spent this year", "今年花费"),
                _ => tr(chinese, "Spent in the last 7 days", "最近 7 天花费"),
            },
        ));
        let whole = money_grouped(cost);
        let cents = whole
            .rfind('.')
            .filter(|at| whole.len() - at == 3)
            .map(|at| whole[at..].to_owned());
        let figure = text_node(
            &document,
            "b",
            "",
            cents
                .as_ref()
                .map(|_| &whole[..whole.len() - 3])
                .unwrap_or(&whole),
        );
        if let Some(cents) = cents {
            let _ = figure.append_child(&text_node(&document, "small", "", &cents));
        }
        let _ = total.append_child(&figure);
        if let Some(change) = change {
            let was = match period.as_str() {
                "month" => tr(chinese, "the same days last month", "上月同期"),
                "year" => tr(chinese, "the same days last year", "去年同期"),
                _ => tr(chinese, "the 7 days before", "前 7 天"),
            };
            let percent = format!("{}%", (change * 100.0).round().abs());
            let words = if change >= 0.0 {
                tr(
                    chinese,
                    &format!("↑ {percent} on {was}"),
                    &format!("较{was}上升 {percent}"),
                )
            } else {
                tr(
                    chinese,
                    &format!("↓ {percent} on {was}"),
                    &format!("较{was}下降 {percent}"),
                )
            };
            let _ = total.append_child(&text_node(&document, "span", "change", &words));
        }
        let _ = head.append_child(&total);
        let _ = head.append_child(&period_bar);
        let _ = overview.append_child(&head);
        let result = inner.result.clone();
        if cost > 0.0 {
            let chart = usage_chart(
                &document,
                &found,
                &period,
                chinese,
                &mut inner.listeners,
                &now,
            );
            let _ = overview.append_child(&chart);
        } else {
            let empty = element(&document, "div", "usage-empty");
            empty.set_text_content(Some(&tr(
                chinese,
                "Nothing spent in this period.",
                "这段时间没有花费。",
            )));
            let _ = overview.append_child(&empty);
        }
        let figures = element(&document, "div", "usage-figures");
        let stat = |label: String, shown: String| {
            let box_ = element(&document, "div", "usage-stat");
            let _ = box_.append_child(&text_node(&document, "span", "", &label));
            let _ = box_.append_child(&text_node(&document, "b", "", &shown));
            box_
        };
        let input: u64 = found
            .iter()
            .map(|session| num_of(session, "input") as u64)
            .sum();
        let output: u64 = found
            .iter()
            .map(|session| num_of(session, "output") as u64)
            .sum();
        let _ = figures.append_child(&stat(
            tr(chinese, "Conversations", "会话"),
            found.len().to_string(),
        ));
        let _ = figures.append_child(&stat(
            tr(chinese, "Per conversation", "平均每个会话"),
            if found.is_empty() {
                "—".to_owned()
            } else {
                money_grouped(cost / found.len() as f64)
            },
        ));
        let _ = figures.append_child(&stat(
            tr(chinese, "Input tokens", "输入 tokens"),
            tokens_short(input),
        ));
        let _ = figures.append_child(&stat(
            tr(chinese, "Output tokens", "输出 tokens"),
            tokens_short(output),
        ));
        let _ = overview.append_child(&figures);
        result.replace_children_with_node_0();
        let _ = result.append_child(&overview);

        let mut models: Vec<(String, f64, bool, usize)> = Vec::new();
        for session in &found {
            let name = str_of(session, "model");
            let cost = num_of(session, "cost");
            let priced = session.get("cost_known").and_then(Value::as_bool) != Some(false);
            if let Some(entry) = models.iter_mut().find(|entry| entry.0 == name) {
                entry.1 += cost;
                entry.2 |= priced;
                entry.3 += 1;
            } else {
                models.push((name, cost, priced, 1));
            }
        }
        if models.is_empty() {
            return;
        }
        let _ = result.append_child(&text_node(
            &document,
            "h3",
            "",
            &tr(chinese, "By model", "按模型"),
        ));
        let ring = model_ring(
            &document,
            &transport,
            &models,
            cost,
            chinese,
            &mut inner.listeners,
        );
        let _ = result.append_child(&ring);
        if found
            .iter()
            .any(|session| session.get("cost_known").and_then(Value::as_bool) == Some(false))
        {
            let _ = result.append_child(&text_node(
                &document,
                "p",
                "lede",
                &tr(
                    chinese,
                    "Some models have no known price, so the totals leave them out.",
                    "部分模型没有已知价格，总计未包含它们。",
                ),
            ));
        }
    }
}

pub struct UsagePage {
    _inner: Rc<RefCell<UsageInner>>,
}

impl UsagePage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Usage page has no document"))?;
        let result = element(&document, "div", "usage-result");
        let _ = host.append_child(&result);
        let inner = Rc::new(RefCell::new(UsageInner {
            host,
            transport,
            chinese,
            data,
            period: "week".to_owned(),
            result,
            listeners: Listeners::default(),
        }));
        UsageInner::draw(&inner);
        Ok(UsagePage { _inner: inner })
    }
}

// ---- Workspaces -----------------------------------------------------------------------------------------

pub struct WorkspacesPage {
    inner: Rc<RefCell<WorkspacesInner>>,
}

struct WorkspacesInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    data: Value,
    listeners: Listeners,
}

impl WorkspacesInner {
    fn draw(&mut self) {
        let Some(document) = self.host.owner_document() else {
            return;
        };
        self.listeners.clear();
        crate::workbench_dom::remove_children(&self.host);
        let total: u64 = items(&self.data)
            .iter()
            .map(|workspace| num_of(workspace, "bytes") as u64)
            .sum();
        let free = num_of(&self.data, "free") as u64;
        let _ = self.host.append_child(&card(
            &document,
            &tr(self.chinese, "Space used", "已用空间"),
            &tr(
                self.chinese,
                &format!("{} free on this disk", size(free)),
                &format!("磁盘剩余 {}", size(free)),
            ),
            &[crate::workbench_dom::value_text(&document, &size(total))],
        ));
        let _ = self.host.append_child(&text_node(
            &document,
            "h3",
            "",
            &tr(self.chinese, "Folders", "目录"),
        ));
        let home = home(&self.transport);
        for workspace in items(&self.data) {
            let owners: Vec<Value> = workspace
                .get("owners")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let owner_names: Vec<String> = owners
                .iter()
                .map(|owner| {
                    let title = str_of(owner, "title");
                    if title.is_empty() {
                        str_of(owner, "id")
                    } else {
                        title
                    }
                })
                .collect();
            let files = num_of(workspace, "files") as u64;
            let partial = bool_of(workspace, "partial");
            let files_words = tr(
                self.chinese,
                &format!(
                    "{files}{} file{}",
                    if partial { "+" } else { "" },
                    if files == 1 { "" } else { "s" }
                ),
                &format!("{files}{} 个文件", if partial { "+" } else { "" }),
            );
            let path = str_of(workspace, "path");
            let row = card(
                &document,
                &if owner_names.is_empty() {
                    tr(self.chinese, "Not used by a conversation", "未被会话使用")
                } else {
                    owner_names.join(", ")
                },
                &format!("{} · {}", short_path(&path, &home), files_words),
                &[crate::workbench_dom::value_text(
                    &document,
                    &size(num_of(workspace, "bytes") as u64),
                )],
            );
            if let Some(what) = row.query_selector(".what span").ok().flatten() {
                let _ = what.class_list().add_1("mono");
            }
            let live: Vec<&Value> = owners
                .iter()
                .filter(|owner| owner.get("trash").and_then(Value::as_bool) != Some(true))
                .collect();
            if live.len() == 1 {
                let id = str_of(live[0], "id");
                let transport = self.transport.clone();
                let open = button(&document, &tr(self.chinese, "Open", "打开"), "btn");
                once_click(&open, move || {
                    let _ = call1(&transport, "openSession", &JsValue::from_str(&id));
                });
                let _ = row.append_child(&open);
            }
            if owners.is_empty() {
                let id = str_of(workspace, "id");
                let transport = self.transport.clone();
                let chinese = self.chinese;
                let clean = button(
                    &document,
                    &tr(self.chinese, "Clean up…", "清理…"),
                    "btn danger",
                );
                let id = id.clone();
                once_click(&clean, move || {
                    let transport = transport.clone();
                    let id = id.clone();
                    spawn_local(async move {
                        let question = tr(
                            chinese,
                            &format!(
                                "Type {id} to delete these files. This cannot be undone. Export anything important first."
                            ),
                            &format!(
                                "输入 {id} 以删除这些文件。此操作无法撤销，请先导出重要内容。"
                            ),
                        );
                        let answer = call2(
                            &transport,
                            "askText",
                            &JsValue::from_str(&tr(
                                chinese,
                                "Permanently remove workspace",
                                "永久删除工作空间",
                            )),
                            &JsValue::from_str(&question),
                        )
                        .ok();
                        let Some(answer) = answer else { return };
                        let Ok(answer) = await_promise(answer).await else {
                            return;
                        };
                        let typed = answer.as_string().unwrap_or_default();
                        if typed.is_empty() {
                            return;
                        }
                        let mut body = serde_json::Map::new();
                        body.insert("id".to_owned(), Value::String(id.clone()));
                        body.insert("confirm".to_owned(), Value::String(typed));
                        if api_await(
                            &transport,
                            "/api/workbench/cleanup",
                            Some(Value::Object(body)),
                        )
                        .await
                        .is_ok()
                        {
                            page_open(&transport, "workspaces");
                        }
                    });
                });
                let _ = row.append_child(&clean);
            }
            let _ = self.host.append_child(&row);
        }
        if items(&self.data).is_empty() {
            let empty = element(&document, "div", "card empty");
            empty.set_text_content(Some(&tr(
                self.chinese,
                "No workspaces yet.",
                "还没有工作空间。",
            )));
            let _ = self.host.append_child(&empty);
        }
        let _ = self.host.append_child(&text_node(
            &document,
            "p",
            "lede",
            &tr(
                self.chinese,
                "A project folder is yours and is never cleaned up here. A workspace of a conversation in \
                 the Trash stays until that conversation is deleted for good.",
                "项目目录属于你，这里不会清理。废纸篓中会话的工作空间会保留，直到该会话被永久删除。",
            ),
        ));
    }
}

impl WorkspacesPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let page = WorkspacesPage {
            inner: Rc::new(RefCell::new(WorkspacesInner {
                host,
                transport,
                chinese,
                data,
                listeners: Listeners::default(),
            })),
        };
        page.inner.borrow_mut().draw();
        Ok(page)
    }
}

// ---- Trash ----------------------------------------------------------------------------------------------

pub struct TrashPage {
    inner: Rc<RefCell<TrashInner>>,
}

struct TrashInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    data: Value,
    listeners: Listeners,
}

impl TrashInner {
    fn draw(&mut self) {
        let Some(document) = self.host.owner_document() else {
            return;
        };
        self.listeners.clear();
        crate::workbench_dom::remove_children(&self.host);
        let home = home(&self.transport);
        for session in items(&self.data) {
            let id = str_of(session, "id");
            let title = {
                let title = str_of(session, "title");
                if title.is_empty() { id.clone() } else { title }
            };
            let cwd = str_of(session, "cwd");
            let transport = self.transport.clone();
            let restore = button(&document, &tr(self.chinese, "Restore", "恢复"), "btn");
            let id_restore = id.clone();
            once_click(&restore, move || {
                let transport = transport.clone();
                let id = id_restore.clone();
                spawn_local(async move {
                    let mut body = serde_json::Map::new();
                    body.insert("id".to_owned(), Value::String(id));
                    if let Ok(done) = api_await(
                        &transport,
                        "/api/workbench/restore",
                        Some(Value::Object(body)),
                    )
                    .await
                    {
                        let _ = call0(&transport, "loadOverview");
                        if let Some(session) = done.get("id").and_then(Value::as_str) {
                            let _ = call1(&transport, "openSession", &JsValue::from_str(session));
                        }
                    }
                });
            });
            let transport = self.transport.clone();
            let chinese = self.chinese;
            let forget = button(
                &document,
                &tr(self.chinese, "Delete…", "删除…"),
                "btn danger",
            );
            let _ =
                forget.set_attribute("title", &tr(self.chinese, "Delete permanently", "永久删除"));
            let id_forget = id.clone();
            let title_forget = title.clone();
            once_click(&forget, move || {
                let transport = transport.clone();
                let id = id_forget.clone();
                let title = title_forget.clone();
                spawn_local(async move {
                    let detail = tr(
                        chinese,
                        &format!(
                            "“{title}” and its history cannot be brought back. The files it changed stay as they are."
                        ),
                        &format!("“{title}”及其记录将无法恢复。它改动过的文件保持不变。"),
                    );
                    let sure = call3(
                        &transport,
                        "confirmDialog",
                        &JsValue::from_str(&tr(chinese, "Delete for good?", "永久删除？")),
                        &JsValue::from_str(&detail),
                        &JsValue::from_str(&tr(chinese, "Delete", "删除")),
                    );
                    let Ok(sure) = sure else { return };
                    let Ok(sure) = await_promise(sure).await else {
                        return;
                    };
                    if !sure.as_bool().unwrap_or(false) {
                        return;
                    }
                    let mut body = serde_json::Map::new();
                    body.insert("id".to_owned(), Value::String(id.clone()));
                    body.insert("confirm".to_owned(), Value::String(id));
                    if api_await(
                        &transport,
                        "/api/workbench/purge",
                        Some(Value::Object(body)),
                    )
                    .await
                    .is_ok()
                    {
                        page_open(&transport, "trash");
                    }
                });
            });
            let _ = self.host.append_child(&card(
                &document,
                &title,
                &if cwd.is_empty() {
                    tr(self.chinese, "No project", "无项目")
                } else {
                    short_path(&cwd, &home)
                },
                &[restore, forget],
            ));
        }
        if items(&self.data).is_empty() {
            let empty = element(&document, "div", "card empty");
            empty.set_text_content(Some(&tr(self.chinese, "Trash is empty.", "废纸篓是空的。")));
            let _ = self.host.append_child(&empty);
        }
        let _ = self.host.append_child(&text_node(
            &document,
            "p",
            "lede",
            &tr(
                self.chinese,
                "Restoring brings back the history, attachments and snapshots. Deleting for good does not \
                 touch the files a conversation changed.",
                "恢复会带回记录、附件与快照。永久删除不会改动会话改过的文件。",
            ),
        ));
    }
}

impl TrashPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let page = TrashPage {
            inner: Rc::new(RefCell::new(TrashInner {
                host,
                transport,
                chinese,
                data,
                listeners: Listeners::default(),
            })),
        };
        page.inner.borrow_mut().draw();
        Ok(page)
    }
}

// ---- Context (compaction) -------------------------------------------------------------------------------

pub struct CompactionPage {
    _inner: Rc<RefCell<CompactionInner>>,
}

struct CompactionInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    session: Option<String>,
    state: Value,
    defaults: Value,
    scope: String,
    listeners: Listeners,
}

impl CompactionInner {
    fn draw(this: &Rc<RefCell<CompactionInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let chinese = inner.chinese;
        let current = inner.scope == "current";
        let saved = if current {
            inner
                .state
                .get("compaction")
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            inner.defaults.clone()
        };
        let saved = if saved.is_object() {
            saved
        } else {
            Value::Null
        };
        let enabled = bool_of(&saved, "enabled");
        let threshold = input_box(
            &document,
            &saved
                .get("threshold_tokens")
                .and_then(Value::as_f64)
                .map(|value| value.to_string())
                .unwrap_or_default(),
            "number",
            &tr(chinese, "Auto", "自动"),
        );
        let reserve = input_box(
            &document,
            &saved
                .get("reserve_tokens")
                .and_then(Value::as_f64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "16384".to_owned()),
            "number",
            "",
        );
        let recent = input_box(
            &document,
            &saved
                .get("keep_recent_tokens")
                .and_then(Value::as_f64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "20000".to_owned()),
            "number",
            "",
        );
        for (node, label) in [
            (
                &threshold,
                tr(chinese, "Start at (tokens)", "触发阈值（tokens）"),
            ),
            (
                &reserve,
                tr(chinese, "Headroom (tokens)", "预留空间（tokens）"),
            ),
            (
                &recent,
                tr(chinese, "Keep recent (tokens)", "保留最近（tokens）"),
            ),
        ] {
            let _ = node.set_attribute("aria-label", &label);
        }
        let _ = threshold.set_attribute("min", "1");
        let _ = reserve.set_attribute("min", "0");
        let _ = recent.set_attribute("min", "0");
        let overrides_text = saved
            .get("model_overrides")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default();
        let (overrides_wrap, overrides) = field(
            &document,
            &tr(chinese, "Per-model overrides (JSON)", "按模型覆盖（JSON）"),
            &overrides_text,
            "textarea",
        );
        let _ = overrides.set_attribute(
            "placeholder",
            r#"{ "model-name": { "threshold_tokens": 150000 } }"#,
        );
        let tuning = element(&document, "div", "settings-block");
        let _ = tuning.append_child(&text_node(
            &document,
            "h3",
            "",
            &tr(chinese, "When to summarize", "何时压缩"),
        ));
        let _ = tuning.append_child(&card(
            &document,
            &tr(chinese, "Start at", "触发阈值"),
            &tr(
                chinese,
                "Tokens in context. Empty: the window, less the headroom",
                "上下文中的 tokens。留空：窗口减去预留空间",
            ),
            &[unit(&document, &threshold, "tokens")],
        ));
        let _ = tuning.append_child(&card(
            &document,
            &tr(chinese, "Headroom", "预留空间"),
            &tr(chinese, "Kept free for the model's reply", "为模型回复预留"),
            &[unit(&document, &reserve, "tokens")],
        ));
        let _ = tuning.append_child(&card(
            &document,
            &tr(chinese, "Keep recent", "保留最近"),
            &tr(
                chinese,
                "The newest messages, kept word for word",
                "最新消息原样保留",
            ),
            &[unit(&document, &recent, "tokens")],
        ));
        let disclosure = disclosure(
            &inner.transport,
            &document,
            &tr(chinese, "Per-model overrides", "按模型覆盖"),
            &[overrides_wrap],
        );
        let _ = tuning.append_child(&disclosure);
        let _ = tuning.set_attribute("hidden", "");
        let target = if inner.session.is_some() {
            select_box(
                &document,
                &[
                    (
                        "defaults".to_owned(),
                        tr(chinese, "New conversations", "新会话"),
                    ),
                    (
                        "current".to_owned(),
                        tr(
                            chinese,
                            "This conversation and new ones",
                            "当前会话及新会话",
                        ),
                    ),
                ],
                &inner.scope,
            )
        } else {
            select_box(&document, &[], "defaults")
        };
        let _ = target.set_attribute("aria-label", &tr(chinese, "Apply to", "应用于"));
        let page = this.clone();
        if inner.session.is_some() {
            let target_next = target.clone();
            once_event(&target, "change", move |_| {
                let next = value_of(&target_next);
                page.borrow_mut().scope = if next == "current" {
                    "current".to_owned()
                } else {
                    "defaults".to_owned()
                };
                CompactionInner::draw(&page);
            });
        }
        let toggle_node = button(&document, "", "switch");
        let _ = toggle_node.set_attribute("role", "switch");
        let _ = toggle_node.set_attribute("aria-checked", if enabled { "true" } else { "false" });
        let _ = toggle_node.set_attribute(
            "aria-label",
            &tr(chinese, "Summarize automatically", "自动压缩"),
        );
        let tuning_for_toggle = tuning.clone();
        let toggle_for_state = toggle_node.clone();
        once_click(&toggle_node, move || {
            let on = toggle_for_state.get_attribute("aria-checked").as_deref() != Some("true");
            let _ =
                toggle_for_state.set_attribute("aria-checked", if on { "true" } else { "false" });
            if on {
                let _ = tuning_for_toggle.remove_attribute("hidden");
            } else {
                let _ = tuning_for_toggle.set_attribute("hidden", "");
            }
        });
        let save = button(&document, &tr(chinese, "Save", "保存"), "btn ink");
        let page = this.clone();
        once_click(&save, move || {
            let page = page.clone();
            spawn_local(async move {
                let (session, transport, current, enabled, threshold, reserve, recent, overrides) = {
                    let inner = page.borrow();
                    (
                        inner.session.clone(),
                        inner.transport.clone(),
                        inner.scope == "current",
                        inner
                            .host
                            .query_selector(".switch")
                            .ok()
                            .flatten()
                            .and_then(|node| node.get_attribute("aria-checked"))
                            .map(|value| value == "true")
                            .unwrap_or(false),
                        inner
                            .host
                            .query_selector("[aria-label='Start at (tokens)']")
                            .ok()
                            .flatten()
                            .map(|node| value_of(&node))
                            .unwrap_or_default(),
                        inner
                            .host
                            .query_selector("[aria-label='Headroom (tokens)']")
                            .ok()
                            .flatten()
                            .map(|node| value_of(&node))
                            .unwrap_or_default(),
                        inner
                            .host
                            .query_selector("[aria-label='Keep recent (tokens)']")
                            .ok()
                            .flatten()
                            .map(|node| value_of(&node))
                            .unwrap_or_default(),
                        inner
                            .host
                            .query_selector("[aria-label='Per-model overrides (JSON)']")
                            .ok()
                            .flatten()
                            .map(|node| value_of(&node))
                            .unwrap_or_default(),
                    )
                };
                let mut next = serde_json::Map::new();
                next.insert("enabled".to_owned(), Value::Bool(enabled));
                next.insert(
                    "threshold_tokens".to_owned(),
                    threshold
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .map(Value::from)
                        .unwrap_or(Value::Null),
                );
                next.insert(
                    "reserve_tokens".to_owned(),
                    reserve
                        .trim()
                        .parse::<f64>()
                        .map(Value::from)
                        .unwrap_or(Value::Null),
                );
                next.insert(
                    "keep_recent_tokens".to_owned(),
                    recent
                        .trim()
                        .parse::<f64>()
                        .map(Value::from)
                        .unwrap_or(Value::Null),
                );
                if !overrides.trim().is_empty() {
                    let parsed = js_sys::JSON::parse(&overrides)
                        .ok()
                        .and_then(|value| js_sys::JSON::stringify(&value).ok()?.as_string())
                        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
                    let Some(parsed) = parsed else {
                        let _ = call1(
                            &transport,
                            "notice",
                            &JsValue::from_str(&tr(
                                false,
                                "The per-model overrides must be JSON.",
                                "按模型覆盖必须是 JSON。",
                            )),
                        );
                        return;
                    };
                    next.insert("model_overrides".to_owned(), parsed);
                }
                let next = Value::Object(next);
                if current {
                    let Some(session) = session else { return };
                    let mut body = serde_json::Map::new();
                    body.insert("key".to_owned(), Value::String("compaction".to_owned()));
                    body.insert("value".to_owned(), next);
                    if let Ok(result) = api_await(
                        &transport,
                        &format!("/api/sessions/{session}/config"),
                        Some(Value::Object(body)),
                    )
                    .await
                    {
                        if let Some(state) = result.get("state").and_then(|state| {
                            js_sys::JSON::parse(&serde_json::to_string(state).unwrap_or_default())
                                .ok()
                        }) {
                            let _ = call1(&transport, "setState", &state);
                        }
                        let busy = result
                            .get("state")
                            .and_then(|state| state.get("busy"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        toast(
                            &transport,
                            &tr(
                                false,
                                if busy {
                                    "Applies after the current turn"
                                } else {
                                    "Context settings saved"
                                },
                                if busy {
                                    "将在当前轮次结束后生效"
                                } else {
                                    "上下文设置已保存"
                                },
                            ),
                        );
                    }
                } else {
                    let mut values = serde_json::Map::new();
                    values.insert("compaction".to_owned(), next);
                    let mut body = serde_json::Map::new();
                    body.insert("values".to_owned(), Value::Object(values));
                    if api_await(
                        &transport,
                        "/api/workbench/advanced",
                        Some(Value::Object(body)),
                    )
                    .await
                    .is_ok()
                    {
                        page.borrow_mut().defaults = page
                            .borrow()
                            .host
                            .owner_document()
                            .map(|_| Value::Null)
                            .unwrap_or(Value::Null);
                        // Keep the saved defaults for the next draw of this page.
                        let saved = {
                            let inner = page.borrow();
                            inner
                                .host
                                .query_selector("[aria-label='Start at (tokens)']")
                                .ok()
                                .flatten()
                                .map(|_| ())
                        };
                        let _ = saved;
                        toast(
                            &transport,
                            &tr(
                                false,
                                "Defaults saved for new conversations",
                                "已保存新会话默认值",
                            ),
                        );
                    }
                }
            });
        });
        inner.host.replace_children_with_node_0();
        let _ = inner.host.append_child(&card(
            &document,
            &tr(chinese, "Summarize automatically", "自动压缩"),
            &tr(
                chinese,
                "Off: the model manages its own context. On: older messages are summarized once the context \
                 fills up, and the original is archived.",
                "关闭：模型自主管理上下文。开启：上下文将满时总结较早消息，并归档原文。",
            ),
            &[toggle_node],
        ));
        if inner.session.is_some() {
            let _ = inner.host.append_child(&card(
                &document,
                &tr(chinese, "Apply to", "应用于"),
                "",
                &[target],
            ));
        }
        let _ = inner.host.append_child(&tuning);
        let _ = inner.host.append_child(&actions(&document, "", &[save]));
        let _ = inner.host.append_child(&text_node(
            &document,
            "p",
            "lede",
            &tr(
                chinese,
                "A summary loses detail and costs tokens of its own. A start above the window, less the \
                 headroom, is capped there.",
                "摘要会丢失细节，并产生额外用量。超过“窗口减预留”的阈值会被截到该值。",
            ),
        ));
        if enabled {
            let _ = tuning.remove_attribute("hidden");
        }
    }
}

impl CompactionPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        session: Option<String>,
        advanced: Value,
        state: Value,
    ) -> Result<Self, JsValue> {
        let defaults = advanced
            .get("values")
            .and_then(|values| values.get("compaction"))
            .cloned()
            .unwrap_or(Value::Null);
        let defaults = if defaults.is_object() {
            defaults
        } else {
            Value::Null
        };
        let inner = Rc::new(RefCell::new(CompactionInner {
            host,
            transport,
            chinese,
            session: session.clone(),
            state,
            defaults,
            scope: if session.is_some() {
                "current".to_owned()
            } else {
                "defaults".to_owned()
            },
            listeners: Listeners::default(),
        }));
        CompactionInner::draw(&inner);
        Ok(CompactionPage { _inner: inner })
    }
}

// ---- Limits ---------------------------------------------------------------------------------------------

pub struct LimitsPage {
    _inner: Rc<RefCell<LimitsInner>>,
}

struct LimitsInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    values: Value,
    listeners: Listeners,
}

impl LimitsPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let inner = Rc::new(RefCell::new(LimitsInner {
            host,
            transport,
            chinese,
            values: data
                .get("values")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default())),
            listeners: Listeners::default(),
        }));
        let page = LimitsPage {
            _inner: inner.clone(),
        };
        LimitsInner::draw(&inner);
        Ok(page)
    }
}

impl LimitsInner {
    fn draw(this: &Rc<RefCell<LimitsInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let values = inner.values.clone();
        let defaults = [
            ("request_max_retries", 4.0),
            ("stream_max_retries", 5.0),
            ("stream_idle_timeout_ms", 300000.0),
        ];
        let mut nodes: Vec<(String, Element)> = Vec::new();
        let mut cards: Vec<Element> = Vec::new();
        let mut number = |key: &str, title: &str, detail: &str, word: &str| {
            let value = values
                .get(key)
                .and_then(Value::as_f64)
                .or_else(|| {
                    defaults
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, value)| *value)
                })
                .map(|value| {
                    if value.fract() == 0.0 {
                        format!("{value:.0}")
                    } else {
                        value.to_string()
                    }
                })
                .unwrap_or_default();
            let node = input_box(&document, &value, "number", "");
            let _ = node.set_attribute("aria-label", title);
            nodes.push((key.to_owned(), node.clone()));
            let control = if word.is_empty() {
                node
            } else {
                unit(&document, &node, word)
            };
            cards.push(card(&document, title, detail, &[control]));
        };
        number(
            "bash_timeout_s",
            &tr(inner.chinese, "Command timeout", "命令超时"),
            &tr(
                inner.chinese,
                "How long one shell command may run",
                "单条 shell 命令的最长运行时间",
            ),
            "s",
        );
        number(
            "request_max_retries",
            &tr(inner.chinese, "Request retries", "请求重试"),
            &tr(inner.chinese, "When a request fails", "请求失败时"),
            "",
        );
        number(
            "stream_max_retries",
            &tr(inner.chinese, "Reconnects", "重连次数"),
            &tr(
                inner.chinese,
                "When a reply's stream breaks",
                "回复流中断时",
            ),
            "",
        );
        number(
            "stream_idle_timeout_ms",
            &tr(
                inner.chinese,
                "Silence before reconnecting",
                "重连前的静默时间",
            ),
            "",
            "ms",
        );
        number(
            "retry_budget_s",
            &tr(inner.chinese, "Retry wait budget", "累计重试等待上限"),
            &tr(
                inner.chinese,
                "Optional; excludes request time",
                "可选；不含请求本身的耗时",
            ),
            "s",
        );
        let network = values
            .get("unbounded_connection_retries")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let network_toggle = toggle(
            &document,
            network,
            &tr(inner.chinese, "Wait for the network", "等待网络恢复"),
            &mut inner.listeners,
            |_| {},
        );
        cards.push(card(
            &document,
            &tr(inner.chinese, "Wait for the network", "等待网络恢复"),
            &tr(
                inner.chinese,
                "Keep retrying while the connection is down",
                "断网时持续重试",
            ),
            &[network_toggle],
        ));
        let policy_text = values
            .get("shell_environment_policy")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default();
        let (policy_wrap, policy) = field(
            &document,
            &tr(inner.chinese, "Shell environment policy", "Shell 环境策略"),
            &policy_text,
            "textarea",
        );
        let _ = policy.set_attribute(
            "aria-label",
            &tr(inner.chinese, "Shell environment policy", "Shell 环境策略"),
        );
        if let Some(label) = policy_wrap.query_selector("span").ok().flatten() {
            let _ = label.append_child(&text_node(
                &document,
                "small",
                "",
                &tr(
                    inner.chinese,
                    "Which variables commands see (JSON)",
                    "命令可以读取哪些环境变量（JSON）",
                ),
            ));
        }
        cards.push(policy_wrap);
        let save = button(&document, &tr(inner.chinese, "Save", "保存"), "btn ink");
        let page = this.clone();
        once_click(&save, move || {
            let page = page.clone();
            spawn_local(async move {
                let (transport, chinese, mut next, policy) = {
                    let inner = page.borrow();
                    let mut next = serde_json::Map::new();
                    // The fields carry the values; read them by their labels in the fixed order.
                    let labels = [
                        ("bash_timeout_s", "Command timeout", "命令超时"),
                        ("request_max_retries", "Request retries", "请求重试"),
                        ("stream_max_retries", "Reconnects", "重连次数"),
                        (
                            "stream_idle_timeout_ms",
                            "Silence before reconnecting",
                            "重连前的静默时间",
                        ),
                        ("retry_budget_s", "Retry wait budget", "累计重试等待上限"),
                    ];
                    for (key, en, zh) in labels {
                        let selector = format!("[aria-label='{}']", tr(inner.chinese, en, zh));
                        let value = inner
                            .host
                            .query_selector(&selector)
                            .ok()
                            .flatten()
                            .map(|node| value_of(&node))
                            .unwrap_or_default();
                        next.insert(
                            key.to_owned(),
                            if value.trim().is_empty() {
                                Value::Null
                            } else {
                                value
                                    .trim()
                                    .parse::<f64>()
                                    .map(Value::from)
                                    .unwrap_or(Value::Null)
                            },
                        );
                    }
                    next.insert(
                        "unbounded_connection_retries".to_owned(),
                        Value::Bool(
                            inner
                                .host
                                .query_selector(".switch")
                                .ok()
                                .flatten()
                                .and_then(|node| node.get_attribute("aria-checked"))
                                .map(|value| value == "true")
                                .unwrap_or(true),
                        ),
                    );
                    let policy = inner
                        .host
                        .query_selector("[aria-label='Shell environment policy']")
                        .ok()
                        .flatten()
                        .map(|node| value_of(&node))
                        .unwrap_or_default();
                    (inner.transport.clone(), inner.chinese, next, policy)
                };
                if !policy.trim().is_empty() {
                    let parsed = js_sys::JSON::parse(&policy)
                        .ok()
                        .and_then(|value| js_sys::JSON::stringify(&value).ok()?.as_string())
                        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
                    let Some(parsed) = parsed else {
                        let _ = call1(
                            &transport,
                            "notice",
                            &JsValue::from_str(&tr(
                                chinese,
                                "The shell environment policy must be JSON.",
                                "Shell 环境策略必须是 JSON。",
                            )),
                        );
                        return;
                    };
                    next.insert("shell_environment_policy".to_owned(), parsed);
                } else {
                    next.insert("shell_environment_policy".to_owned(), Value::Null);
                }
                let mut body = serde_json::Map::new();
                body.insert("values".to_owned(), Value::Object(next));
                if api_await(
                    &transport,
                    "/api/workbench/advanced",
                    Some(Value::Object(body)),
                )
                .await
                .is_ok()
                {
                    toast(
                        &transport,
                        &tr(chinese, "Saved for new conversations", "已保存，新会话生效"),
                    );
                }
            });
        });
        let mut content = cards;
        content.push(actions(
            &document,
            &tr(
                inner.chinese,
                "New conversations use these.",
                "新会话使用这些设置。",
            ),
            &[save],
        ));
        let details = disclosure(
            &inner.transport,
            &document,
            &tr(inner.chinese, "Commands and network", "命令与网络"),
            &content,
        );
        inner.host.replace_children_with_node_0();
        let _ = inner.host.append_child(&details);
    }
}

// ---- Health ---------------------------------------------------------------------------------------------

pub struct HealthPage {
    _inner: Rc<RefCell<HealthInner>>,
}

struct HealthInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    data: Value,
    listeners: Listeners,
}

fn desktop_has(transport: &JsValue, name: &str) -> bool {
    call1(transport, "desktopHas", &JsValue::from_str(name))
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

impl HealthPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let inner = Rc::new(RefCell::new(HealthInner {
            host,
            transport,
            chinese,
            data,
            listeners: Listeners::default(),
        }));
        let page = HealthPage {
            _inner: inner.clone(),
        };
        HealthInner::draw(&inner);
        Ok(page)
    }
}

impl HealthInner {
    fn draw(this: &Rc<RefCell<HealthInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let chinese = inner.chinese;
        let transport = inner.transport.clone();
        let data = inner.data.clone();
        let draft_error = call0(&transport, "storageError")
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_default();
        let mut help = Vec::new();
        let copy_diag = button(
            &document,
            &tr(chinese, "Copy diagnostics", "复制诊断信息"),
            "btn",
        );
        {
            let transport = transport.clone();
            let data = data.clone();
            let draft_error = draft_error.clone();
            once_click(&copy_diag, move || {
                let origin = window()
                    .ok()
                    .and_then(|window| window.location().origin().ok())
                    .unwrap_or_default();
                let payload = crate::workbench_settings::diagnostics_payload(
                    data.clone(),
                    &draft_error,
                    &origin,
                );
                let _ = call2(
                    &transport,
                    "copy",
                    &JsValue::from_str(&serde_json::to_string_pretty(&payload).unwrap_or_default()),
                    &JsValue::from_str("diagnostics copied"),
                );
            });
        }
        help.push(card(
            &document,
            &tr(chinese, "Diagnostics", "诊断信息"),
            &tr(
                chinese,
                "The service's state for a bug report, without your files or keys",
                "用于反馈问题的服务状态，不含文件与密钥",
            ),
            &[copy_diag],
        ));
        let flush = button(
            &document,
            &tr(chinese, "Flush drafts", "立即保存草稿"),
            "btn",
        );
        {
            let transport = transport.clone();
            once_click(&flush, move || {
                let transport = transport.clone();
                spawn_local(async move {
                    let _ = call0(&transport, "keepDraft");
                    let _ = call0(&transport, "saveDrafts");
                    if let Ok(value) = call0(&transport, "flushStorage") {
                        let _ = await_promise(value).await;
                    }
                    toast(&transport, &tr(false, "Drafts saved", "草稿已保存"));
                });
            });
        }
        let export = button(
            &document,
            &tr(chinese, "Export current draft", "导出当前草稿"),
            "btn",
        );
        {
            let transport = transport.clone();
            once_click(&export, move || {
                let _ = call0(&transport, "exportDraft");
            });
        }
        help.push(card(
            &document,
            &tr(chinese, "The message box", "输入框"),
            &tr(
                chinese,
                "What you are writing is saved as you type",
                "输入的内容会随时保存",
            ),
            &[flush, export],
        ));
        if desktop_has(&transport, "restartService") {
            let restart = button(
                &document,
                &tr(chinese, "Restart service…", "重启服务…"),
                "btn",
            );
            {
                let transport = transport.clone();
                once_click(&restart, move || {
                    let transport = transport.clone();
                    spawn_local(async move {
                        let sure = call3(
                            &transport,
                            "confirmDialog",
                            &JsValue::from_str(&tr(
                                chinese,
                                "Restart local service?",
                                "重启本地服务？",
                            )),
                            &JsValue::from_str(&tr(
                                chinese,
                                "Running agent tasks block restart. Local terminals will be closed. \
                                 Conversations and saved drafts are kept.",
                                "运行中的任务会阻止重启。终端会关闭，会话与草稿会保留。",
                            )),
                            &JsValue::from_str(&tr(chinese, "Restart", "重启")),
                        );
                        let Ok(sure) = sure else { return };
                        let Ok(sure) = await_promise(sure).await else {
                            return;
                        };
                        if !sure.as_bool().unwrap_or(false) {
                            return;
                        }
                        let _ = call0(&transport, "keepDraft");
                        let _ = call0(&transport, "saveDrafts");
                        if let Ok(value) = call0(&transport, "flushStorage") {
                            let _ = await_promise(value).await;
                        }
                        let _ = call1(
                            &transport,
                            "desktopCall",
                            &JsValue::from_str("restartService"),
                        );
                    });
                });
            }
            help.push(card(
                &document,
                &tr(chinese, "Restart the service", "重启服务"),
                &tr(
                    chinese,
                    "Running turns stop a restart. Terminals close; conversations and drafts are kept.",
                    "运行中的任务会阻止重启。终端会关闭，会话与草稿会保留。",
                ),
                &[restart],
            ));
        }
        if desktop_has(&transport, "checkUpdates") {
            let updates = button(
                &document,
                &tr(chinese, "Check for updates", "检查更新"),
                "btn",
            );
            {
                let transport = transport.clone();
                once_click(&updates, move || {
                    let transport = transport.clone();
                    spawn_local(async move {
                        if let Ok(value) = call1(
                            &transport,
                            "desktopCall",
                            &JsValue::from_str("checkUpdates"),
                        ) && let Ok(result) = await_promise(value).await
                        {
                            let message = Reflect::get(&result, &JsValue::from_str("message"))
                                .ok()
                                .and_then(|value| value.as_string())
                                .unwrap_or_else(|| {
                                    tr(chinese, "Update check finished.", "更新检查完成。")
                                });
                            toast(&transport, &message);
                        }
                    });
                });
            }
            help.push(card(
                &document,
                &tr(chinese, "Updates", "更新"),
                "",
                &[updates],
            ));
        }
        let config_ok = bool_of(&data, "config_ok");
        let config = card(
            &document,
            &tr(chinese, "Configuration", "配置"),
            &str_of(&data, "config_error"),
            &[crate::workbench_dom::value_text(
                &document,
                &if config_ok {
                    tr(chinese, "Valid", "有效")
                } else {
                    tr(chinese, "Invalid", "无效")
                },
            )],
        );
        if !config_ok {
            let repair = button(
                &document,
                &tr(chinese, "Back up and reset…", "备份并重置…"),
                "btn danger",
            );
            {
                let transport = transport.clone();
                once_click(&repair, move || {
                    let transport = transport.clone();
                    spawn_local(async move {
                        let sure = call3(
                            &transport,
                            "confirmDialog",
                            &JsValue::from_str(&tr(
                                chinese,
                                "Reset invalid configuration?",
                                "重置无效配置？",
                            )),
                            &JsValue::from_str(&tr(
                                chinese,
                                "The original file is backed up, never discarded.",
                                "原文件会被备份，不会丢弃。",
                            )),
                            &JsValue::from_str(&tr(chinese, "Back up & reset", "备份并重置")),
                        );
                        let Ok(sure) = sure else { return };
                        let Ok(sure) = await_promise(sure).await else {
                            return;
                        };
                        if !sure.as_bool().unwrap_or(false) {
                            return;
                        }
                        let mut body = serde_json::Map::new();
                        body.insert("confirm".to_owned(), Value::Bool(true));
                        if let Ok(done) = api_await(
                            &transport,
                            "/api/workbench/repair-config",
                            Some(Value::Object(body)),
                        )
                        .await
                        {
                            let backup = done.get("backup").and_then(Value::as_str).unwrap_or("");
                            toast(&transport, &format!("Backup: {backup}"));
                            page_open(&transport, "health");
                        }
                    });
                });
            }
            let _ = config.append_child(&repair);
        }
        let started = num_of(&data, "started");
        let started: String = Date::new(&JsValue::from_f64(started * 1000.0))
            .to_locale_string("en", &JsValue::UNDEFINED)
            .into();
        let busy = bool_of(&data, "busy");
        let git = bool_of(&data, "git");
        inner.host.replace_children_with_node_0();
        let _ = inner.host.append_child(&text_node(
            &document,
            "h3",
            "",
            &tr(chinese, "Local service", "本机服务"),
        ));
        let _ = inner.host.append_child(&card(
            &document,
            &tr(chinese, "Status", "状态"),
            &tr(
                chinese,
                &format!("Started {started}"),
                &format!("启动于 {started}"),
            ),
            &[crate::workbench_dom::value_text(
                &document,
                &if busy {
                    tr(chinese, "Working", "运行中")
                } else {
                    tr(chinese, "Healthy · idle", "正常 · 空闲")
                },
            )],
        ));
        let _ = inner.host.append_child(&card(
            &document,
            &tr(chinese, "Process", "进程"),
            "",
            &[crate::workbench_dom::value_text(
                &document,
                &format!("PID {}", num_of(&data, "pid") as u64),
            )],
        ));
        let _ = inner.host.append_child(&card(
            &document,
            "Git",
            "",
            &[crate::workbench_dom::value_text(
                &document,
                &if git {
                    tr(chinese, "Available", "可用")
                } else {
                    tr(chinese, "Not found", "未找到")
                },
            )],
        ));
        let _ = inner.host.append_child(&card(
            &document,
            &tr(chinese, "Storage", "存储"),
            &tr(
                chinese,
                &format!(
                    "{} of interface data · {} terminals",
                    size(num_of(&data, "ui_bytes") as u64),
                    num_of(&data, "terminals") as u64
                ),
                &format!(
                    "界面数据 {} · {} 个终端",
                    size(num_of(&data, "ui_bytes") as u64),
                    num_of(&data, "terminals") as u64
                ),
            ),
            &[crate::workbench_dom::value_text(
                &document,
                &tr(
                    chinese,
                    &format!("{} free", size(num_of(&data, "disk_free") as u64)),
                    &format!("剩余 {}", size(num_of(&data, "disk_free") as u64)),
                ),
            )],
        ));
        let _ = inner.host.append_child(&config);
        if !draft_error.is_empty() {
            let _ = inner
                .host
                .append_child(&text_node(&document, "p", "lede warn", &draft_error));
        }
        let _ = inner.host.append_child(&text_node(
            &document,
            "h3",
            "",
            &tr(chinese, "Help", "帮助"),
        ));
        for item in help {
            let _ = inner.host.append_child(&item);
        }
    }
}

// ---- Web preview ----------------------------------------------------------------------------------------

pub struct PreviewPage {
    _inner: Rc<RefCell<PreviewInner>>,
}

struct PreviewInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    session: Option<String>,
    saved: serde_json::Map<String, Value>,
    phone: bool,
    address: Element,
    frame: Element,
    stage: Element,
    problem: Element,
    wide: Option<Element>,
    narrow: Option<Element>,
    listeners: Listeners,
}

impl PreviewPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        session: Option<String>,
    ) -> Result<Self, JsValue> {
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the preview page has no document"))?;
        let saved = call1(
            &transport,
            "recall",
            &JsValue::from_str("freehand.previewURLs"),
        )
        .ok()
        .and_then(|value| {
            if value.is_null() || value.is_undefined() {
                None
            } else {
                js_sys::JSON::stringify(&value)
                    .ok()
                    .and_then(|text| text.as_string())
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .and_then(|value| value.as_object().cloned())
            }
        })
        .unwrap_or_default();
        let phone = call1(
            &transport,
            "recall",
            &JsValue::from_str("freehand.previewPhone"),
        )
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
        let address = input_box(&document, "", "text", "localhost:3000");
        address.set_class_name("preview-address");
        let _ = address.set_attribute(
            "aria-label",
            &tr(chinese, "Development server URL", "开发服务器地址"),
        );
        let frame = element(&document, "iframe", "dev-preview");
        let _ = frame.set_attribute("title", "Local development server");
        let _ = frame.set_attribute(
            "sandbox",
            "allow-scripts allow-forms allow-same-origin allow-modals allow-downloads",
        );
        let _ = frame.set_attribute("referrerpolicy", "no-referrer");
        let stage = element(&document, "div", "preview-stage");
        let problem = element(&document, "p", "preview-problem");
        let inner = Rc::new(RefCell::new(PreviewInner {
            host,
            transport,
            chinese,
            session,
            saved,
            phone,
            address,
            frame,
            stage,
            problem,
            wide: None,
            narrow: None,
            listeners: Listeners::default(),
        }));
        PreviewInner::draw(&inner);
        Ok(PreviewPage { _inner: inner })
    }
}

impl PreviewInner {
    fn fit(this: &Rc<RefCell<PreviewInner>>) {
        let inner = this.borrow();
        let _ = inner
            .stage
            .class_list()
            .toggle_with_force("phone", inner.phone);
        if let Some(wide) = &inner.wide {
            let _ = wide.set_attribute("aria-pressed", &inner.phone.to_string());
        }
        if let Some(narrow) = &inner.narrow {
            let _ = narrow.set_attribute("aria-pressed", &inner.phone.to_string());
        }
    }

    fn draw(this: &Rc<RefCell<PreviewInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let chinese = inner.chinese;
        let transport = inner.transport.clone();
        let session = inner.session.clone();
        let saved_url = session
            .as_ref()
            .and_then(|session| inner.saved.get(session))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        set_value(&inner.address, &saved_url);
        let page = this.clone();
        let wide = icon_button(
            &transport,
            &document,
            "monitor",
            &tr(chinese, "As wide as the panel", "与面板同宽"),
            "toggle",
            &mut inner.listeners,
            move || {
                page.borrow_mut().phone = false;
                let _ = call2(
                    &page.borrow().transport,
                    "keep",
                    &JsValue::from_str("freehand.previewPhone"),
                    &JsValue::from_bool(false),
                );
                PreviewInner::fit(&page);
            },
        )
        .unwrap_or_else(|_| element(&document, "button", "icon toggle"));
        let page = this.clone();
        let narrow = icon_button(
            &transport,
            &document,
            "phone",
            &tr(chinese, "As wide as a phone", "手机宽度"),
            "toggle",
            &mut inner.listeners,
            move || {
                page.borrow_mut().phone = true;
                let _ = call2(
                    &page.borrow().transport,
                    "keep",
                    &JsValue::from_str("freehand.previewPhone"),
                    &JsValue::from_bool(true),
                );
                PreviewInner::fit(&page);
            },
        )
        .unwrap_or_else(|_| element(&document, "button", "icon toggle"));
        inner.wide = Some(wide.clone());
        inner.narrow = Some(narrow.clone());
        let devices = element(&document, "span", "preview-devices");
        let _ = devices.append_child(&wide);
        let _ = devices.append_child(&narrow);
        let native = desktop_has(&transport, "openPreview");
        let _ = devices.set_attribute("hidden", if native { "" } else { "hidden" });
        let page = this.clone();
        let refresh = icon_button(
            &transport,
            &document,
            "refresh",
            &tr(chinese, "Load again", "重新加载"),
            "",
            &mut inner.listeners,
            move || PreviewInner::connect(&page, true),
        )
        .unwrap_or_else(|_| element(&document, "button", "icon refresh"));
        let page = this.clone();
        let external = icon_button(
            &transport,
            &document,
            "external",
            &tr(chinese, "Open in your browser", "在浏览器中打开"),
            "",
            &mut inner.listeners,
            move || {
                let url = match PreviewInner::load(&page, false) {
                    Some(url) => url,
                    None => return,
                };
                if !url.is_empty() {
                    let _ = call1(
                        &page.borrow().transport,
                        "openWindow",
                        &JsValue::from_str(&url),
                    );
                }
            },
        )
        .unwrap_or_else(|_| element(&document, "button", "icon refresh"));
        let form = element(&document, "form", "preview-bar");
        let _ = form.append_child(&refresh);
        let _ = form.append_child(&inner.address);
        let _ = form.append_child(&devices);
        let _ = form.append_child(&external);
        let page = this.clone();
        let _ = inner.listeners.event(&form, "submit", move |event| {
            event.prevent_default();
            PreviewInner::connect(&page, true);
        });
        let page = this.clone();
        let terminal = button(
            &document,
            &tr(chinese, "Open a terminal", "打开终端"),
            "btn",
        );
        once_click(&terminal, move || {
            let _ = call0(&page.borrow().transport, "terminalShow");
        });
        let page = this.clone();
        let go = button(&document, &tr(chinese, "Open", "打开"), "btn ink");
        once_click(&go, move || PreviewInner::connect(&page, true));
        let empty = panel_empty(
            &transport,
            &document,
            "globe",
            &tr(chinese, "Preview a local site", "预览本地网站"),
            &tr(
                chinese,
                "Start your dev server in a terminal, then type its address above. Only addresses on \
                 this computer open here.",
                "先在终端里启动开发服务器，再在上方输入它的地址。这里只能打开本机地址。",
            ),
            &[terminal, go],
        );
        inner.stage.append_child(&empty).ok();
        let _ = inner
            .stage
            .class_list()
            .toggle_with_force("phone", inner.phone);
        if let Some(wide) = &inner.wide {
            let _ = wide.set_attribute("aria-pressed", &inner.phone.to_string());
        }
        if let Some(narrow) = &inner.narrow {
            let _ = narrow.set_attribute("aria-pressed", &inner.phone.to_string());
        }
        inner.host.replace_children_with_node_0();
        let _ = inner.host.append_child(&form);
        let _ = inner.host.append_child(&inner.stage);
        let _ = inner.host.append_child(&inner.problem);
        drop(inner);
        if !saved_url.is_empty() {
            PreviewInner::connect(this, true);
        }
    }

    fn connect(this: &Rc<RefCell<PreviewInner>>, activate: bool) {
        match PreviewInner::load(this, activate) {
            Some(_) => {}
            None => {
                let message = PreviewInner::take_problem(this);
                {
                    let inner = this.borrow();
                    inner.problem.set_text_content(Some(&message));
                }
            }
        }
    }

    fn take_problem(this: &Rc<RefCell<PreviewInner>>) -> String {
        let inner = this.borrow();
        inner.problem.text_content().unwrap_or_default()
    }

    fn load(this: &Rc<RefCell<PreviewInner>>, activate: bool) -> Option<String> {
        let (typed, hostname, port) = {
            let inner = this.borrow();
            let typed = value_of(&inner.address).trim().to_owned();
            let location = window().ok()?.location();
            (
                if typed.is_empty() {
                    "localhost:3000".to_owned()
                } else {
                    typed
                },
                location.hostname().ok()?,
                location.port().ok()?,
            )
        };
        let target = match crate::workbench_files::preview_address(&typed, &hostname, &port) {
            Ok(target) => target,
            Err(message) => {
                this.borrow().problem.set_text_content(Some(&message));
                return None;
            }
        };
        {
            let mut inner = this.borrow_mut();
            set_value(&inner.address, &target.display);
            let session = inner.session.clone();
            if let Some(session) = session {
                inner
                    .saved
                    .insert(session, Value::String(target.display.clone()));
                let _ = call2(
                    &inner.transport,
                    "keep",
                    &JsValue::from_str("freehand.previewURLs"),
                    &js_sys::JSON::parse(&serde_json::to_string(&inner.saved).unwrap_or_default())
                        .unwrap_or(JsValue::NULL),
                );
            }
            inner.problem.set_text_content(None);
        }
        let native = desktop_has(&this.borrow().transport, "openPreview");
        if native {
            if activate {
                let chinese = this.borrow().chinese;
                let document = this.borrow().host.owner_document()?;
                let url = target.href.clone();
                let page = this.clone();
                let go = button(&document, &tr(chinese, "Open", "打开"), "btn ink");
                once_click(&go, move || PreviewInner::connect(&page, true));
                let empty = panel_empty(
                    &this.borrow().transport,
                    &document,
                    "globe",
                    &tr(
                        chinese,
                        "Preview opened in a separate window",
                        "预览已在独立窗口打开",
                    ),
                    &tr(
                        chinese,
                        "The local site cannot access this conversation or its commands.",
                        "本地站点无法访问此会话及其命令。",
                    ),
                    &[go],
                );
                let transport = this.borrow().transport.clone();
                this.borrow().stage.replace_children_with_node_0();
                this.borrow().stage.append_child(&empty).ok();
                let _ = call1(&transport, "previewWindow", &JsValue::from_str(&url));
            }
            return Some(target.href);
        }
        {
            let inner = this.borrow();
            let _ = inner.frame.set_attribute("src", &target.href);
            if activate {
                inner.stage.replace_children_with_node_0();
                let _ = inner.stage.append_child(&inner.frame);
                inner.problem.set_text_content(Some(&tr(
                    inner.chinese,
                    "A blank page? The server may refuse to be framed: open it in your browser.",
                    "页面空白？服务器可能禁止嵌入，请在浏览器中打开。",
                )));
            }
        }
        Some(target.href)
    }
}

// ---- Activity -------------------------------------------------------------------------------------------

pub struct ActivityPage {
    _inner: Rc<RefCell<ActivityInner>>,
}

struct TaskCard {
    root: Element,
    dot: Element,
    title: Element,
    sub: Element,
    now: Element,
    side: Element,
    actions: Element,
}

struct ActivityInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    filter: String,
    first: bool,
    items: Vec<Value>,
    cards: std::collections::BTreeMap<String, TaskCard>,
    list: Element,
    tabs: Element,
    all: Element,
    listeners: Listeners,
    timer: Option<crate::workbench_dom::Timer>,
    timer_tick: u32,
}

fn task_failed(task: &Value) -> bool {
    !bool_of(task, "busy")
        && ["error", "failed", "interrupted"].contains(&str_of(task, "status").as_str())
}

fn task_unread(task: &Value, transport: &JsValue) -> bool {
    if bool_of(task, "busy") {
        return false;
    }
    let seen = call2(
        transport,
        "reviewedAt",
        &js_sys::JSON::parse(
            &serde_json::to_string(task.get("id").unwrap_or(&Value::Null)).unwrap_or_default(),
        )
        .unwrap_or(JsValue::NULL),
        &JsValue::from_f64(num_of(task, "seen")),
    )
    .ok()
    .and_then(|value| value.as_f64())
    .unwrap_or_else(|| num_of(task, "seen"));
    num_of(task, "updated") > seen + 1.0
}

fn matches_filter(task: &Value, filter: &str, transport: &JsValue) -> bool {
    match filter {
        "running" => bool_of(task, "busy"),
        "failed" => task_failed(task) && task_unread(task, transport),
        "unread" => task_unread(task, transport),
        _ => true,
    }
}

fn clock_text(since: f64) -> String {
    let total = (crate::workbench_dom::now_seconds() - since).max(0.0) as u64;
    if total < 60 {
        format!("{total}s")
    } else if total < 3600 {
        format!("{}:{:02}", total / 60, total % 60)
    } else {
        format!(
            "{}:{:02}:{:02}",
            total / 3600,
            (total / 60) % 60,
            total % 60
        )
    }
}

fn ago_text(updated: f64, chinese: bool) -> String {
    let minutes = ((crate::workbench_dom::now_seconds() - updated).max(0.0) / 60.0).round() as u64;
    if minutes < 1 {
        tr(chinese, "just now", "刚刚")
    } else if minutes < 60 {
        tr(
            chinese,
            &format!("{minutes} min ago"),
            &format!("{minutes} 分钟前"),
        )
    } else if minutes < 1440 {
        tr(
            chinese,
            &format!("{} h ago", minutes / 60),
            &format!("{} 小时前", minutes / 60),
        )
    } else {
        tr(
            chinese,
            &format!("{} d ago", minutes / 1440),
            &format!("{} 天前", minutes / 1440),
        )
    }
}

fn status_text(task: &Value, chinese: bool) -> String {
    let status = str_of(task, "status");
    match status.as_str() {
        "replied" => tr(chinese, "Done", "已完成"),
        "error" | "failed" => tr(chinese, "Failed", "失败"),
        "interrupted" => tr(chinese, "Interrupted", "已中断"),
        "" => tr(chinese, "Idle", "空闲"),
        other => other.replace('_', " "),
    }
}

fn doing_text(doing: &Value, chinese: bool) -> String {
    if doing.is_null() {
        return tr(chinese, "Working in another window", "在另一个窗口中运行");
    }
    match str_of(doing, "kind").as_str() {
        "thinking" => tr(chinese, "Working", "工作中"),
        "writing" => tr(chinese, "Writing a reply", "正在写回复"),
        "retrying" => tr(chinese, "Retrying…", "正在重试…"),
        "compacting" => tr(chinese, "Compacting the context…", "正在压缩上下文…"),
        "tool" => tr(
            chinese,
            &format!("Using {}…", str_of(doing, "text")),
            &format!("正在使用 {}…", str_of(doing, "text")),
        ),
        _ => {
            let text = str_of(doing, "text");
            if text.is_empty() {
                tr(chinese, "Working…", "运行中…")
            } else {
                text
            }
        }
    }
}

impl ActivityPage {
    pub fn new(host: Element, transport: JsValue, chinese: bool) -> Result<Self, JsValue> {
        let document = host
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the Activity page has no document"))?;
        let list = element(&document, "div", "act-list");
        let tabs = element(&document, "div", "wb-tabs act-tabs");
        let all = button(
            &document,
            &tr(chinese, "Mark all reviewed", "全部标为已查看"),
            "btn act-all",
        );
        let inner = Rc::new(RefCell::new(ActivityInner {
            host,
            transport,
            chinese,
            filter: "running".to_owned(),
            first: true,
            items: Vec::new(),
            cards: Default::default(),
            list,
            tabs,
            all,
            listeners: Listeners::default(),
            timer: None,
            timer_tick: 0,
        }));
        ActivityInner::draw_shell(&inner);
        ActivityInner::reload(&inner);
        ActivityInner::start_timer(&inner);
        Ok(ActivityPage { _inner: inner })
    }
}

impl ActivityInner {
    fn draw_shell(this: &Rc<RefCell<ActivityInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        crate::workbench_dom::remove_children(&inner.host);
        let bar = element(&document, "div", "act-bar");
        let _ = bar.append_child(&inner.tabs);
        let _ = bar.append_child(&inner.all);
        let _ = inner.host.append_child(&bar);
        let _ = inner.host.append_child(&inner.list);
        let filters = [
            ("running", tr(inner.chinese, "Running", "运行中")),
            ("failed", tr(inner.chinese, "Failed", "失败")),
            ("unread", tr(inner.chinese, "Needs review", "待查看")),
            ("all", tr(inner.chinese, "All", "全部")),
        ];
        for (key, label) in filters {
            let tab = button(&document, &label, "btn");
            let _ = tab.set_attribute("data-filter", key);
            let _ = tab.append_child(&text_node(&document, "span", "count", ""));
            let page = Rc::downgrade(this);
            let _ = inner.listeners.click(&tab, move || {
                let Some(page) = page.upgrade() else { return };
                {
                    let mut inner = page.borrow_mut();
                    if inner.filter == key {
                        return;
                    }
                    inner.filter = key.to_owned();
                    for card in inner.cards.values() {
                        card.root.remove();
                    }
                    inner.cards.clear();
                    inner.list.replace_children_with_node_0();
                }
                ActivityInner::reload(&page);
            });
            let _ = inner.tabs.append_child(&tab);
        }
        let all = inner.all.clone();
        let page = Rc::downgrade(this);
        let _ = inner.listeners.click(&all, move || {
            let Some(page) = page.upgrade() else { return };
            let (ids, chinese) = {
                let inner = page.borrow();
                let ids: Vec<(String, f64)> = inner
                    .items
                    .iter()
                    .filter(|task| matches_filter(task, &inner.filter, &inner.transport))
                    .map(|task| (str_of(task, "id"), num_of(task, "seen")))
                    .collect();
                (ids, inner.chinese)
            };
            ActivityInner::review(&page, ids, chinese);
        });
        let list = inner.list.clone();
        let weak = Rc::downgrade(this);
        let _ = inner.listeners.event(&list, "click", move |event| {
            if let Some(page) = weak.upgrade() {
                Self::card_action(&page, &event);
            }
        });
        let weak = Rc::downgrade(this);
        let _ = inner.listeners.keydown(&list, move |event| {
            if event.key() == "Enter"
                && let Some(page) = weak.upgrade()
            {
                Self::card_action(&page, event.as_ref());
            }
        });
    }

    fn card_action(this: &Rc<RefCell<Self>>, event: &web_sys::Event) {
        let Some(target) = event
            .target()
            .and_then(|target| target.dyn_into::<Element>().ok())
        else {
            return;
        };
        let Some(card) = target.closest(".act-card:not(.leaving)").ok().flatten() else {
            return;
        };
        if event.type_() == "keydown" && target != card {
            return;
        }
        let Some(id) = card.get_attribute("data-id") else {
            return;
        };
        event.prevent_default();
        let (transport, chinese) = {
            let inner = this.borrow();
            (inner.transport.clone(), inner.chinese)
        };
        if let Ok(Some(stop)) = target.closest(".act-stop") {
            let _ = stop.set_attribute("disabled", "");
            let _ = stop.set_attribute("title", &tr(chinese, "Stopping…", "正在停止…"));
            spawn_local(async move {
                let _ = api_await(
                    &transport,
                    &format!("/api/sessions/{id}/interrupt"),
                    Some(json!({})),
                )
                .await;
            });
        } else if target.closest(".act-review").ok().flatten().is_some() {
            let seen = this
                .borrow()
                .items
                .iter()
                .find(|task| task["id"].as_str() == Some(id.as_str()))
                .map_or(0.0, |task| num_of(task, "seen"));
            Self::review(this, vec![(id, seen)], chinese);
        } else {
            let _ = call1(&transport, "openSession", &JsValue::from_str(&id));
        }
    }

    fn reload(this: &Rc<RefCell<ActivityInner>>) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let (transport, session, active_now) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    call0(&inner.transport, "session")
                        .ok()
                        .and_then(|value| value.as_string()),
                    active(&inner.host),
                )
            };
            if !active_now {
                return;
            }
            let path = format!("/api/workbench/tasks?{}", query(&[("session", session)]));
            let Ok(data) = api_await(&transport, &path, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else {
                return;
            };
            ActivityInner::apply(&page, &data);
        });
    }

    fn apply(this: &Rc<RefCell<ActivityInner>>, data: &Value) {
        let mut inner = this.borrow_mut();
        if !active(&inner.host) {
            return;
        }
        inner.items = items(data).to_vec();
        let transport = inner.transport.clone();
        let chinese = inner.chinese;
        if inner.first
            && !inner.items.iter().any(|task| bool_of(task, "busy"))
            && inner.items.iter().any(|task| task_unread(task, &transport))
        {
            inner.filter = "unread".to_owned();
        }
        inner.first = false;
        let shown: Vec<Value> = inner
            .items
            .iter()
            .filter(|task| matches_filter(task, &inner.filter, &transport))
            .cloned()
            .collect();
        let ids: std::collections::BTreeSet<String> =
            shown.iter().map(|task| str_of(task, "id")).collect();
        let leaving: Vec<String> = inner
            .cards
            .keys()
            .filter(|id| !ids.contains(*id))
            .cloned()
            .collect();
        for id in leaving {
            if let Some(card) = inner.cards.remove(&id) {
                ActivityInner::leave(card.root);
            }
        }
        let mut at: Option<Element> = None;
        for task in &shown {
            let id = str_of(task, "id");
            let card = match inner.cards.get(&id) {
                Some(card) => card,
                None => {
                    let card = Self::make_card(&inner.host, &id);
                    let root = card.root.clone();
                    inner.cards.insert(id.clone(), card);
                    let _ = root.class_list().add_1("entering");
                    inner.cards.get(&id).expect("a card was inserted")
                }
            };
            Self::fill_card(card, task, &transport, chinese);
            let next = match &at {
                Some(node) => node.next_element_sibling(),
                None => inner.list.first_element_child(),
            };
            let node: Option<Element> = Some(card.root.clone());
            if next != node {
                match &at {
                    Some(node) => {
                        let _ = inner
                            .list
                            .insert_before(&card.root, node.next_sibling().as_ref());
                    }
                    None => {
                        let _ = inner.list.insert_before(
                            &card.root,
                            next.as_ref()
                                .map(|node| node.unchecked_ref::<web_sys::Node>()),
                        );
                    }
                }
            }
            at = Some(card.root.clone());
        }
        inner.draw_tabs();
        inner.draw_empty();
        let _ = inner.tabs.set_attribute("data-filter", &inner.filter);
    }

    fn make_card(host: &Element, id: &str) -> TaskCard {
        let document = host.owner_document().expect("a document");
        let root = element(&document, "div", "act-card");
        let _ = root.set_attribute("tabindex", "0");
        let _ = root.set_attribute("role", "button");
        let _ = root.set_attribute("data-id", id);
        let dot = element(&document, "span", "act-dot");
        let main = element(&document, "div", "act-main");
        let side = element(&document, "div", "act-side");
        let actions = element(&document, "div", "act-actions");
        let title = element(&document, "div", "act-title");
        let sub = element(&document, "div", "act-sub");
        let now = element(&document, "div", "act-now");
        let _ = main.append_child(&title);
        let _ = main.append_child(&sub);
        let _ = main.append_child(&now);
        let _ = root.append_child(&dot);
        let _ = root.append_child(&main);
        let _ = root.append_child(&side);
        let _ = root.append_child(&actions);
        TaskCard {
            root,
            dot,
            title,
            sub,
            now,
            side,
            actions,
        }
    }

    fn fill_card(card: &TaskCard, task: &Value, transport: &JsValue, chinese: bool) {
        let busy = bool_of(task, "busy");
        let failed = task_failed(task);
        let unread = task_unread(task, transport);
        let kind = if busy {
            "working"
        } else if failed {
            "failed"
        } else if unread {
            "unread"
        } else {
            "idle"
        };
        let root = &card.root;
        if root.get_attribute("data-kind").as_deref() != Some(kind) {
            let _ = root.set_attribute("data-kind", kind);
            let _ = card.dot.set_attribute("class", &format!("act-dot {kind}"));
            if kind == "working"
                && let Some(style) = card.dot.dyn_ref::<HtmlElement>().map(HtmlElement::style)
            {
                let _ = style.set_property(
                    "animation-delay",
                    &format!("-{:.3}s", (js_sys::Date::now() % 5200.0) / 1000.0),
                );
            }
            card.actions.replace_children_with_node_0();
            if kind != "idle" {
                let (glyph, class, label) = if busy {
                    ("stop", "icon act-stop", tr(chinese, "Stop", "停止"))
                } else {
                    (
                        "check",
                        "icon act-review",
                        tr(chinese, "Mark reviewed", "标为已查看"),
                    )
                };
                let document = root.owner_document().expect("a document");
                let action = button(&document, "", class);
                let _ = action.set_attribute("title", &label);
                let _ = action.set_attribute("aria-label", &label);
                if let Some(icon) = icon(transport, glyph) {
                    let _ = action.append_child(&icon);
                }
                let _ = card.actions.append_child(&action);
            }
        }
        let title = str_of(task, "title");
        let shown_title = if title.is_empty() {
            tr(chinese, "(no title)", "（无标题）")
        } else {
            title.clone()
        };
        card.title.set_text_content(Some(&shown_title));
        let project = {
            let project = str_of(task, "project");
            if project == "No project" {
                tr(chinese, "Conversation", "对话")
            } else {
                project
            }
        };
        let mut detail = vec![project, str_of(task, "branch")];
        let model = str_of(task, "model");
        if !model.is_empty() {
            detail.push(call1_string(transport, "modelLabel", &model));
        }
        if busy {
            let steps = num_of(task, "steps") as u64;
            let commands = num_of(task, "commands") as u64;
            if steps > 0 {
                detail.push(tr(
                    chinese,
                    &format!("{steps} steps"),
                    &format!("{steps} 步"),
                ));
            }
            if commands > 0 {
                detail.push(tr(
                    chinese,
                    &format!("{commands} commands"),
                    &format!("{commands} 条命令"),
                ));
            }
        }
        card.sub.set_text_content(Some(
            &detail
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        ));
        if busy {
            let doing = task.get("doing").cloned().unwrap_or(Value::Null);
            let raw = str_of(&doing, "kind") == "command" && str_of(&doing, "label").is_empty();
            let _ = card
                .now
                .set_attribute("class", if raw { "act-now cmd" } else { "act-now" });
            card.now.replace_children_with_node_0();
            if raw {
                if let Some(icon) = icon(transport, "prompt") {
                    let _ = card.now.append_child(&icon);
                }
                let _ = card.now.append_child(&text_node(
                    &root.owner_document().expect("a document"),
                    "code",
                    "",
                    &str_of(&doing, "text"),
                ));
            } else {
                let label = str_of(&doing, "label");
                let words = if label.is_empty() {
                    doing_text(&doing, chinese)
                } else {
                    label.clone()
                };
                let _ = card.now.append_child(&text_node(
                    &root.owner_document().expect("a document"),
                    "span",
                    "shimmer",
                    &words,
                ));
            }
            let _ = card.now.set_attribute(
                "title",
                &if raw {
                    str_of(&doing, "text")
                } else {
                    str_of(&doing, "label")
                },
            );
            let since = if num_of(task, "since") > 0.0 {
                num_of(task, "since")
            } else {
                num_of(task, "updated")
            };
            let _ = root.set_attribute("data-since", &since.to_string());
            card.side.replace_children_with_node_0();
            let _ = card.side.append_child(&text_node(
                &root.owner_document().expect("a document"),
                "span",
                "act-clock",
                &clock_text(since),
            ));
        } else {
            let _ = card
                .now
                .set_attribute("class", if failed { "act-now bad" } else { "act-now" });
            let summary = str_of(task, "summary");
            let _ = card.now.set_attribute("title", &summary);
            let words = if failed && !summary.is_empty() {
                format!("{}: {summary}", status_text(task, chinese))
            } else {
                status_text(task, chinese)
            };
            card.now.set_text_content(Some(&words));
            card.side.replace_children_with_node_0();
            let _ = card.side.append_child(&text_node(
                &root.owner_document().expect("a document"),
                "span",
                "act-ago",
                &ago_text(num_of(task, "updated"), chinese),
            ));
        }
    }

    fn leave(root: Element) {
        if root.class_list().contains("leaving") {
            return;
        }
        if let Some(element) = root.dyn_ref::<HtmlElement>() {
            let _ = element
                .style()
                .set_property("height", &format!("{}px", element.offset_height()));
        }
        let _ = root.class_list().add_1("leaving");
        let root_next = root.clone();
        let _ = set_timeout(260, move || {
            root_next.remove();
        });
    }

    fn review(this: &Rc<RefCell<ActivityInner>>, ids: Vec<(String, f64)>, chinese: bool) {
        {
            let inner = this.borrow();
            for (id, _) in &ids {
                let _ = call2(
                    &inner.transport,
                    "markSeen",
                    &JsValue::from_str(id),
                    &JsValue::from_f64(crate::workbench_dom::now_seconds()),
                );
            }
            let _ = call0(&inner.transport, "drawSessions");
        }
        let mut inner = this.borrow_mut();
        for (id, _) in &ids {
            let keep = inner
                .items
                .iter()
                .find(|task| str_of(task, "id") == *id)
                .map(|task| matches_filter(task, &inner.filter, &inner.transport))
                .unwrap_or(false);
            if !keep && let Some(card) = inner.cards.remove(id) {
                ActivityInner::leave(card.root);
            }
        }
        inner.draw_tabs();
        inner.draw_empty();
        if ids.len() == 1 {
            let label = tr(chinese, "Marked as reviewed", "已标为已查看");
            inner.toast_review(&label, ids, chinese);
        } else {
            let label = tr(
                chinese,
                &format!("{} marked as reviewed", ids.len()),
                &format!("已将 {} 个标为已查看", ids.len()),
            );
            inner.toast_review(&label, ids, chinese);
        }
    }

    fn toast_review(&self, label: &str, ids: Vec<(String, f64)>, chinese: bool) {
        let page = Rc::new(RefCell::new((
            ids,
            self.transport.clone(),
            chinese,
            self.chinese,
        )));
        let undo = Closure::once_into_js(move || {
            let (ids, transport, chinese, _) = &*page.borrow();
            for (id, at) in ids {
                let _ = call2(
                    transport,
                    "unmarkSeen",
                    &JsValue::from_str(id),
                    &JsValue::from_f64(if *at > 0.0 { *at } else { 0.0 }),
                );
            }
            let _ = call0(transport, "drawSessions");
            let _ = chinese;
        });
        let _ = call3(
            &self.transport,
            "toastAction",
            &JsValue::from_str(label),
            &JsValue::from_str(&tr(chinese, "Undo", "撤销")),
            &undo,
        );
    }

    fn draw_tabs(&self) {
        let document = self.host.owner_document().expect("a document");
        let Ok(tabs) = self.tabs.query_selector_all("button") else {
            return;
        };
        for index in 0..tabs.length() {
            let Some(tab) = tabs.item(index) else {
                continue;
            };
            let tab = tab.unchecked_into::<Element>();
            let filter = tab.get_attribute("data-filter").unwrap_or_default();
            let count = if filter == "all" {
                0
            } else {
                self.items
                    .iter()
                    .filter(|task| matches_filter(task, &filter, &self.transport))
                    .count()
            };
            let _ = tab
                .class_list()
                .toggle_with_force("on", filter == self.filter);
            if let Some(count_node) = tab.query_selector(".count").ok().flatten() {
                count_node.set_text_content(Some(&if count > 0 {
                    count.to_string()
                } else {
                    String::new()
                }));
            }
        }
        let _ = document;
    }

    fn draw_empty(&self) {
        let none = self
            .list
            .query_selector(".act-card:not(.leaving)")
            .ok()
            .flatten()
            .is_none();
        let shown = self.list.query_selector(".act-empty").ok().flatten();
        if none && shown.is_none() {
            let document = self.host.owner_document().expect("a document");
            let title = match self.filter.as_str() {
                "running" => tr(self.chinese, "Nothing running", "没有运行中的会话"),
                "failed" => tr(self.chinese, "Nothing failed", "没有失败的会话"),
                "unread" => tr(self.chinese, "All caught up", "都看过了"),
                _ => tr(self.chinese, "No conversations", "没有会话"),
            };
            let detail = match self.filter.as_str() {
                "running" => tr(
                    self.chinese,
                    "Conversations that are working appear here, with what they are doing.",
                    "正在运行的会话会显示在这里，以及它们此刻在做什么。",
                ),
                _ => tr(
                    self.chinese,
                    "Reviewed ones leave this list; All still has them.",
                    "标为已查看后会离开这个列表，“全部”里仍然能找到。",
                ),
            };
            let empty = panel_empty(&self.transport, &document, "activity", &title, &detail, &[]);
            let _ = empty.class_list().add_1("act-empty");
            let _ = self.list.append_child(&empty);
        }
        if !none && let Some(shown) = shown {
            shown.remove();
        }
        let hide = !(self.filter == "failed" || self.filter == "unread") || none;
        if hide {
            let _ = self.all.set_attribute("hidden", "hidden");
        } else {
            let _ = self.all.remove_attribute("hidden");
        }
    }

    fn start_timer(this: &Rc<RefCell<ActivityInner>>) {
        let weak = Rc::downgrade(this);
        let timer = crate::workbench_dom::every(1000, move || {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let tick = {
                let mut inner = page.borrow_mut();
                if !active(&inner.host) {
                    return;
                }
                for card in inner.cards.values() {
                    if card.root.get_attribute("data-kind").as_deref() != Some("working") {
                        continue;
                    }
                    if let Some(since) = card
                        .root
                        .get_attribute("data-since")
                        .and_then(|value| value.parse().ok())
                        && let Some(clock) = card.side.query_selector(".act-clock").ok().flatten()
                    {
                        clock.set_text_content(Some(&clock_text(since)));
                    }
                }
                inner.timer_tick += 1;
                inner.timer_tick
            };
            if tick % 3 == 0 {
                ActivityInner::reload(&page);
            }
        });
        if let Ok(timer) = timer {
            this.borrow_mut().timer = Some(timer);
        }
    }
}

// ---- Files ----------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct FilesChoice {
    pub folder: String,
    pub root: String,
    pub order: String,
    pub mode: String,
}

pub type FilesAt = Rc<RefCell<std::collections::BTreeMap<String, FilesChoice>>>;

pub struct FilesPage {
    inner: Rc<RefCell<FilesInner>>,
}

struct FilesInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    session: Option<String>,
    key: String,
    files_at: FilesAt,
    panel: crate::workbench_panels_wasm::FilesPanel,
    root: String,
    folder: String,
    order: String,
    mode: String,
    mounted: bool,
}

impl FilesPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        session: Option<String>,
        files_at: FilesAt,
    ) -> Result<Self, JsValue> {
        let key = session.clone().unwrap_or_default();
        let saved = files_at.borrow().get(&key).cloned().unwrap_or_default();
        let root = if saved.root.is_empty() {
            "work".to_owned()
        } else {
            saved.root
        };
        let folder = if saved.folder.is_empty() {
            ".".to_owned()
        } else {
            saved.folder
        };
        let order = if saved.order.is_empty() {
            "name".to_owned()
        } else {
            saved.order
        };
        let mode = if saved.mode.is_empty() {
            "all".to_owned()
        } else {
            saved.mode
        };
        let mut panel = crate::workbench_panels_wasm::FilesPanel::new(&root);
        panel.set_order(&order);
        panel.set_show(&mode);
        let page = FilesPage {
            inner: Rc::new(RefCell::new(FilesInner {
                host,
                transport,
                chinese,
                session,
                key,
                files_at,
                panel,
                root,
                folder,
                order,
                mode,
                mounted: false,
            })),
        };
        FilesInner::reload(&page.inner);
        Ok(page)
    }
}

fn files_transport(weak: std::rc::Weak<RefCell<FilesInner>>, shell_transport: JsValue) -> JsValue {
    let object = js_sys::Object::new();
    let set = |name: &str, value: JsValue| {
        let _ = Reflect::set(&object, &JsValue::from_str(name), &value);
    };
    {
        let shell = shell_transport.clone();
        set(
            "icon",
            Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |name: JsValue| {
                let name = name.as_string().unwrap_or_default();
                icon(&shell, &name)
                    .map(JsValue::from)
                    .unwrap_or(JsValue::NULL)
            })
            .into_js_value(),
        );
    }
    set(
        "size",
        Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |bytes: JsValue| {
            JsValue::from_str(&size(bytes.as_f64().unwrap_or(0.0) as u64))
        })
        .into_js_value(),
    );
    {
        let weak = weak.clone();
        set(
            "query",
            Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    inner
                        .borrow_mut()
                        .panel
                        .set_query(&value.as_string().unwrap_or_default());
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        let shell = shell_transport.clone();
        set(
            "preview",
            Closure::<dyn FnMut(JsValue)>::new(move |path: JsValue| {
                let Some(inner) = weak.upgrade() else { return };
                let (session, transport) = {
                    let inner = inner.borrow();
                    (inner.session.clone(), inner.transport.clone())
                };
                if let Some(session) = session {
                    let _ = call2(
                        &transport,
                        "previewFile",
                        &JsValue::from_str(&session),
                        &path,
                    );
                }
                let _ = shell;
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "openFolder",
            Closure::<dyn FnMut(JsValue)>::new(move |path: JsValue| {
                let Some(inner) = weak.upgrade() else { return };
                let path = path.as_string().unwrap_or_default();
                inner.borrow_mut().folder = path;
                FilesInner::reload(&inner);
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "tools",
            Closure::<dyn FnMut(JsValue)>::new(move |anchor: JsValue| {
                let Some(inner) = weak.upgrade() else { return };
                FilesInner::tools(&inner, anchor);
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "menu",
            Closure::<dyn FnMut(JsValue, JsValue, JsValue)>::new(
                move |anchor: JsValue, path: JsValue, directory: JsValue| {
                    let Some(inner) = weak.upgrade() else { return };
                    let directory = directory.as_bool().unwrap_or(false);
                    FilesInner::row_menu(
                        &inner,
                        anchor,
                        &path.as_string().unwrap_or_default(),
                        directory,
                    );
                },
            )
            .into_js_value(),
        );
    }
    object.into()
}

impl FilesInner {
    fn choices(&self) -> FilesChoice {
        FilesChoice {
            folder: self.folder.clone(),
            root: self.root.clone(),
            order: self.order.clone(),
            mode: self.mode.clone(),
        }
    }

    fn remember(&self) {
        self.files_at
            .borrow_mut()
            .insert(self.key.clone(), self.choices());
    }

    fn reload(this: &Rc<RefCell<FilesInner>>) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session, root, folder, mode, active_now) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.session.clone(),
                    inner.root.clone(),
                    inner.folder.clone(),
                    inner.mode.clone(),
                    active(&inner.host),
                )
            };
            if !active_now {
                return;
            }
            let path = format!(
                "/api/workbench/files?{}",
                query(&[
                    ("session", session.clone()),
                    ("root", Some(root.clone())),
                    ("path", Some(folder.clone())),
                ])
            );
            let Ok(data) = api_await(&transport, &path, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else { return };
            {
                let mut inner = page.borrow_mut();
                if !active(&inner.host) {
                    return;
                }
                inner.folder = str_of(&data, "folder");
                if let Ok(text) = serde_json::to_string(&data) {
                    let _ = inner.panel.load(&text);
                }
                inner.remember();
            }
            if mode == "changed"
                && let Some(session) = &session
            {
                let path = format!("/api/sessions/{session}/changes");
                if let Ok(changes) = api_await(&transport, &path, None).await {
                    let paths: Vec<Value> = changes
                        .get("files")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|file| Value::String(str_of(&file, "path")))
                        .collect();
                    if let Some(page) = weak.upgrade() {
                        let mut inner = page.borrow_mut();
                        if let Ok(text) = serde_json::to_string(&paths) {
                            let _ = inner.panel.set_changed(&text);
                        }
                    }
                }
            }
            let Some(page) = weak.upgrade() else { return };
            let mut inner = page.borrow_mut();
            if !active(&inner.host) {
                return;
            }
            if inner.mounted {
                let _ = inner.panel.render();
            } else {
                let weak = Rc::downgrade(&page);
                let transport_object = files_transport(weak, inner.transport.clone());
                let host = inner.host.clone();
                let chinese = inner.chinese;
                let mounted = inner.panel.mount(host, chinese, transport_object);
                if mounted.is_ok() {
                    inner.mounted = true;
                }
            }
        });
    }

    fn tools(this: &Rc<RefCell<FilesInner>>, anchor: JsValue) {
        let (transport, root, folder, order, mode, chinese, session) = {
            let inner = this.borrow();
            (
                inner.transport.clone(),
                inner.root.clone(),
                inner.folder.clone(),
                inner.order.clone(),
                inner.mode.clone(),
                inner.chinese,
                inner.session.clone(),
            )
        };
        let items = js_sys::Array::new();
        let tick = |on: bool, words: String| {
            JsValue::from_str(&format!("{}{}", if on { "✓ " } else { "" }, words))
        };
        items.push(&JsValue::from_str(&tr(chinese, "Show", "显示")));
        for (label, next_root, next_mode) in [
            (tr(chinese, "All files", "全部文件"), "work", "all"),
            (
                tr(chinese, "Changed files", "改动的文件"),
                "work",
                "changed",
            ),
            (
                tr(chinese, "Conversation data", "会话数据"),
                "session",
                "all",
            ),
        ] {
            let entry = js_sys::Array::new();
            entry.push(&tick(
                (next_root == "work" && mode == "all" && root == "work")
                    || (next_root == "work" && mode == "changed" && root == "work")
                    || (next_root == "session" && root == "session"),
                label,
            ));
            let page = this.clone();
            let next_root = next_root.to_owned();
            let next_mode = next_mode.to_owned();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    let mut inner = page.borrow_mut();
                    inner.root = next_root.clone();
                    inner.mode = next_mode.clone();
                    inner.folder = ".".to_owned();
                    inner.panel.set_root(&next_root);
                    let order = inner.order.clone();
                    inner.panel.set_order(&order);
                    inner.panel.set_show(&next_mode);
                    inner.panel.set_query("");
                    inner.remember();
                    drop(inner);
                    FilesInner::reload(&page);
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        items.push(&JsValue::from_str("-"));
        items.push(&JsValue::from_str(&tr(chinese, "Sort by", "排序")));
        for (name, next_order) in [
            (tr(chinese, "Name", "名称"), "name"),
            (tr(chinese, "Recently modified", "最近修改"), "modified"),
        ] {
            let entry = js_sys::Array::new();
            entry.push(&tick(order == next_order, name));
            let page = this.clone();
            let next_order = next_order.to_owned();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    let mut inner = page.borrow_mut();
                    inner.order = next_order.clone();
                    inner.panel.set_order(&next_order);
                    inner.remember();
                    let _ = inner.panel.render();
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        items.push(&JsValue::from_str("-"));
        {
            let entry = js_sys::Array::new();
            entry.push(&JsValue::from_str(&tr(
                chinese,
                "Open working folder",
                "打开工作文件夹",
            )));
            let transport = transport.clone();
            let session = session.clone();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    let transport = transport.clone();
                    let session = session.clone();
                    spawn_local(async move {
                        let mut body = serde_json::Map::new();
                        if let Some(session) = session {
                            body.insert("session".to_owned(), Value::String(session));
                        }
                        let _ = api_await(
                            &transport,
                            "/api/workbench/open-folder",
                            Some(Value::Object(body)),
                        )
                        .await;
                    });
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        {
            let entry = js_sys::Array::new();
            entry.push(&JsValue::from_str(&tr(
                chinese,
                "Open in editor",
                "在编辑器中打开",
            )));
            let transport = transport.clone();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    let _ = call1(&transport, "editor", &JsValue::from_str("."));
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        {
            let entry = js_sys::Array::new();
            entry.push(&JsValue::from_str(&tr(
                chinese,
                "Move to project…",
                "迁移到项目…",
            )));
            let page = this.clone();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    FilesInner::promote(&page);
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        let _ = call2(&transport, "popMenu", &anchor, &items);
        let _ = folder;
    }

    fn promote(this: &Rc<RefCell<FilesInner>>) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, chinese, session) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.chinese,
                    inner.session.clone(),
                )
            };
            let asked = call2(
                &transport,
                "askText",
                &JsValue::from_str(&tr(chinese, "Move to project", "迁移到项目")),
                &JsValue::from_str(&tr(
                    chinese,
                    "Choose a new absolute project folder. Files will be copied or moved there. You will \
                     choose how to preserve the original files next.",
                    "选择一个绝对项目目录。文件将被复制或移动，接下来你会选择原文件的处理方式。",
                )),
            );
            let Ok(asked) = asked else { return };
            let Ok(destination) = await_promise(asked).await else {
                return;
            };
            let Some(destination) = destination.as_string() else {
                return;
            };
            if destination.is_empty() {
                return;
            }
            let choices = js_sys::Array::new();
            for (label, value) in [
                (
                    tr(chinese, "Copy (keep original)", "复制（保留原文件）"),
                    "copy",
                ),
                (tr(chinese, "Move files", "移动文件"), "move"),
            ] {
                let pair = js_sys::Array::new();
                pair.push(&JsValue::from_str(&label));
                pair.push(&JsValue::from_str(value));
                choices.push(&pair);
            }
            let picked = call_args(
                &transport,
                "choose",
                &[
                    JsValue::from_str(&tr(
                        chinese,
                        "Copy or move working files?",
                        "复制还是移动工作文件？",
                    )),
                    JsValue::from_str(&tr(
                        chinese,
                        "The original conversation and its context stay in place. Moving leaves its working \
                         folder empty and old file links may no longer work. Shared workspaces can only be copied.",
                        "原会话及其上下文保持不变。移动后工作目录会清空，旧文件链接可能失效。共享工作空间只能复制。",
                    )),
                    choices.into(),
                ],
            );
            let Ok(picked) = picked else { return };
            let Ok(picked) = await_promise(picked).await else {
                return;
            };
            let Some(picked) = picked.as_string() else {
                return;
            };
            let mut body = serde_json::Map::new();
            if let Some(session) = &session {
                body.insert("session".to_owned(), Value::String(session.clone()));
            }
            body.insert("destination".to_owned(), Value::String(destination.clone()));
            body.insert("move".to_owned(), Value::Bool(picked == "move"));
            body.insert("confirm".to_owned(), Value::Bool(true));
            let Ok(done) = api_await(
                &transport,
                "/api/workbench/promote",
                Some(Value::Object(body)),
            )
            .await
            else {
                return;
            };
            if let Some(path) = done.get("path").and_then(Value::as_str) {
                let _ = call1(&transport, "addProject", &JsValue::from_str(path));
            }
            let _ = call1(
                &transport,
                "toast",
                &JsValue::from_str(
                    "Project ready. Start a new conversation there; the original conversation history is preserved.",
                ),
            );
        });
    }

    fn row_menu(this: &Rc<RefCell<FilesInner>>, anchor: JsValue, path: &str, directory: bool) {
        let (transport, chinese, session) = {
            let inner = this.borrow();
            (
                inner.transport.clone(),
                inner.chinese,
                inner.session.clone(),
            )
        };
        if directory {
            let items = js_sys::Array::new();
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            items.push(&JsValue::from_str(&name));
            {
                let entry = js_sys::Array::new();
                entry.push(&JsValue::from_str("Open"));
                let page = this.clone();
                let path = path.to_owned();
                entry.push(
                    &Closure::<dyn FnMut()>::new(move || {
                        page.borrow_mut().folder = path.clone();
                        FilesInner::reload(&page);
                    })
                    .into_js_value(),
                );
                items.push(&entry);
            }
            {
                let entry = js_sys::Array::new();
                entry.push(&JsValue::from_str("Open in editor"));
                let transport = transport.clone();
                let path = path.to_owned();
                entry.push(
                    &Closure::<dyn FnMut()>::new(move || {
                        let _ = call1(&transport, "editor", &JsValue::from_str(&path));
                    })
                    .into_js_value(),
                );
                items.push(&entry);
            }
            items.push(&JsValue::from_str("-"));
            {
                let entry = js_sys::Array::new();
                entry.push(&JsValue::from_str("Copy path"));
                let transport = transport.clone();
                let path = path.to_owned();
                entry.push(
                    &Closure::<dyn FnMut()>::new(move || {
                        let _ = call2(
                            &transport,
                            "copy",
                            &JsValue::from_str(&path),
                            &JsValue::from_str("path copied"),
                        );
                    })
                    .into_js_value(),
                );
                items.push(&entry);
            }
            let _ = call2(&transport, "popMenu", &anchor, &items);
        } else {
            let extra = js_sys::Array::new();
            {
                let pair = js_sys::Array::new();
                pair.push(&JsValue::from_str(&tr(chinese, "Save as…", "另存为…")));
                let page = this.clone();
                let path = path.to_owned();
                pair.push(
                    &Closure::<dyn FnMut()>::new(move || {
                        FilesInner::save_as(&page, &path);
                    })
                    .into_js_value(),
                );
                extra.push(&pair);
            }
            {
                let pair = js_sys::Array::new();
                pair.push(&JsValue::from_str("Feedback"));
                let transport = transport.clone();
                let path = path.to_owned();
                pair.push(
                    &Closure::<dyn FnMut()>::new(move || {
                        let _ = call1(&transport, "feedback", &JsValue::from_str(&path));
                    })
                    .into_js_value(),
                );
                extra.push(&pair);
            }
            let mut session = session;
            if session.is_none() {
                session = Some(String::new());
            }
            let _ = call_args(
                &transport,
                "fileMenu",
                &[
                    anchor,
                    JsValue::from_str(session.as_deref().unwrap_or("")),
                    JsValue::from_str(path),
                    extra.into(),
                ],
            );
        }
    }

    fn save_as(this: &Rc<RefCell<FilesInner>>, path: &str) {
        let weak = Rc::downgrade(this);
        let path = path.to_owned();
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session, chinese) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.session.clone(),
                    inner.chinese,
                )
            };
            let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let desktop_save = call1(&transport, "desktopHas", &JsValue::from_str("saveAs"))
                .ok()
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let asked = if desktop_save {
                call_args(
                    &transport,
                    "desktopCall",
                    &[JsValue::from_str("saveAs"), JsValue::from_str(&name)],
                )
            } else {
                call2(
                    &transport,
                    "askText",
                    &JsValue::from_str("Save a copy"),
                    &JsValue::from_str(
                        "Absolute destination path, including the new name. Existing files are never overwritten.",
                    ),
                )
            };
            let Ok(asked) = asked else { return };
            let Ok(destination) = await_promise(asked).await else {
                return;
            };
            let Some(destination) = destination.as_string() else {
                return;
            };
            if destination.is_empty() {
                return;
            }
            let mut body = serde_json::Map::new();
            if let Some(session) = session {
                body.insert("session".to_owned(), Value::String(session));
            }
            body.insert("path".to_owned(), Value::String(path.clone()));
            body.insert("destination".to_owned(), Value::String(destination));
            if api_await(
                &transport,
                "/api/workbench/save-as",
                Some(Value::Object(body)),
            )
            .await
            .is_ok()
            {
                let _ = call1(
                    &transport,
                    "toast",
                    &JsValue::from_str(&tr(chinese, "Copy saved", "副本已保存")),
                );
            }
        });
    }
}

// ---- Git ------------------------------------------------------------------------------------------------

pub struct GitPage {
    _inner: Rc<RefCell<GitInner>>,
}

struct GitInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    session: Option<String>,
    panel: crate::workbench_panels_wasm::GitPanel,
    data: Value,
    mounted: bool,
}

impl GitPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        session: Option<String>,
        data: Value,
    ) -> Result<Self, JsValue> {
        let json = serde_json::to_string(&data)
            .map_err(|error| JsValue::from_str(&format!("git data: {error}")))?;
        let panel = crate::workbench_panels_wasm::GitPanel::new(&json)?;
        let inner = Rc::new(RefCell::new(GitInner {
            host,
            transport,
            chinese,
            session,
            panel,
            data,
            mounted: false,
        }));
        GitInner::mount(&inner);
        Ok(GitPage { _inner: inner })
    }
}

fn git_transport(weak: std::rc::Weak<RefCell<GitInner>>, shell_transport: JsValue) -> JsValue {
    let object = js_sys::Object::new();
    let set = |name: &str, value: JsValue| {
        let _ = Reflect::set(&object, &JsValue::from_str(name), &value);
    };
    {
        let shell = shell_transport.clone();
        set(
            "icon",
            Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |name: JsValue| {
                icon(&shell, &name.as_string().unwrap_or_default())
                    .map(JsValue::from)
                    .unwrap_or(JsValue::NULL)
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitMenu",
            Closure::<dyn FnMut(JsValue)>::new(move |anchor: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    GitInner::menu(&inner, anchor);
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitTab",
            Closure::<dyn FnMut(JsValue)>::new(move |index: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let index = index.as_f64().unwrap_or(0.0) as usize;
                    let mut inner = inner.borrow_mut();
                    let _ = inner.panel.set_tab(index);
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitSelect",
            Closure::<dyn FnMut(JsValue, JsValue, JsValue)>::new(
                move |path: JsValue, chosen: JsValue, _: JsValue| {
                    if let Some(inner) = weak.upgrade() {
                        let mut inner = inner.borrow_mut();
                        inner.panel.select(
                            &path.as_string().unwrap_or_default(),
                            chosen.as_bool().unwrap_or(false),
                        );
                        let _ = inner.panel.render();
                    }
                },
            )
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitShow",
            Closure::<dyn FnMut(JsValue, JsValue, JsValue)>::new(
                move |path: JsValue, staged: JsValue, _: JsValue| {
                    if let Some(inner) = weak.upgrade() {
                        GitInner::show(
                            &inner,
                            path.as_string().unwrap_or_default(),
                            staged.as_bool().unwrap_or(false),
                        );
                    }
                },
            )
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitCommit",
            Closure::<dyn FnMut(JsValue)>::new(move |revision: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    GitInner::commit(&inner, revision.as_string().unwrap_or_default());
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitAction",
            Closure::<dyn FnMut(JsValue, JsValue, JsValue)>::new(
                move |action: JsValue, argument: JsValue, _: JsValue| {
                    if let Some(inner) = weak.upgrade() {
                        GitInner::action(
                            &inner,
                            &action.as_string().unwrap_or_default(),
                            &argument.as_string().unwrap_or_default(),
                        );
                    }
                },
            )
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "gitPrompt",
            Closure::<dyn FnMut(JsValue)>::new(move |action: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    GitInner::prompt(&inner, &action.as_string().unwrap_or_default());
                }
            })
            .into_js_value(),
        );
    }
    {
        let shell = shell_transport.clone();
        set(
            "diffHtml",
            Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |patch: JsValue| {
                call1(&shell, "diffHtml", &patch).unwrap_or(JsValue::NULL)
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "preview",
            Closure::<dyn FnMut(JsValue)>::new(move |path: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let (transport, session) = {
                        let inner = inner.borrow();
                        (inner.transport.clone(), inner.session.clone())
                    };
                    if let Some(session) = session {
                        let _ = call2(
                            &transport,
                            "previewFile",
                            &JsValue::from_str(&session),
                            &path,
                        );
                    }
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "feedback",
            Closure::<dyn FnMut(JsValue)>::new(move |path: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let transport = inner.borrow().transport.clone();
                    let _ = call1(&transport, "feedback", &path);
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "editor",
            Closure::<dyn FnMut(JsValue)>::new(move |path: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let transport = inner.borrow().transport.clone();
                    let _ = call1(&transport, "editor", &path);
                }
            })
            .into_js_value(),
        );
    }
    object.into()
}

impl GitInner {
    fn mount(this: &Rc<RefCell<GitInner>>) {
        let weak = Rc::downgrade(this);
        let (host, transport, chinese) = {
            let inner = this.borrow();
            (inner.host.clone(), inner.transport.clone(), inner.chinese)
        };
        let object = git_transport(weak, transport);
        if let Ok(mut inner) = this.try_borrow_mut()
            && inner.panel.mount(host, chinese, object).is_ok()
        {
            inner.mounted = true;
        }
    }

    fn reload(this: &Rc<RefCell<GitInner>>) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session, active_now) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.session.clone(),
                    active(&inner.host),
                )
            };
            if !active_now {
                return;
            }
            let path = format!("/api/workbench/git?{}", query(&[("session", session)]));
            let Ok(data) = api_await(&transport, &path, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else { return };
            let Ok(text) = serde_json::to_string(&data) else {
                return;
            };
            let mut inner = page.borrow_mut();
            if !active(&inner.host) {
                return;
            }
            inner.data = data;
            if inner.mounted {
                let _ = inner.panel.set_data(&text);
            }
        });
    }

    fn op(this: &Rc<RefCell<GitInner>>, action: &str, extra: serde_json::Map<String, Value>) {
        let weak = Rc::downgrade(this);
        let action = action.to_owned();
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session, chinese) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.session.clone(),
                    inner.chinese,
                )
            };
            let mut body = extra;
            if let Some(session) = session {
                body.insert("session".to_owned(), Value::String(session));
            }
            body.insert("action".to_owned(), Value::String(action));
            let Ok(result) =
                api_await(&transport, "/api/workbench/git", Some(Value::Object(body))).await
            else {
                return;
            };
            if let Some(output) = result
                .get("output")
                .and_then(Value::as_str)
                .filter(|output| !output.is_empty())
            {
                let tail: String = output
                    .chars()
                    .rev()
                    .take(300)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let _ = call1(&transport, "toast", &JsValue::from_str(&tail));
            }
            if let Some(path) = result.get("path").and_then(Value::as_str) {
                let _ = call1(&transport, "addProject", &JsValue::from_str(path));
                let _ = call1(
                    &transport,
                    "toast",
                    &JsValue::from_str(&tr(
                        chinese,
                        "Worktree created. New conversations here have an isolated working folder.",
                        "工作树已创建。这里的新会话拥有独立的工作目录。",
                    )),
                );
            } else {
                GitInner::reload(&page);
            }
        });
    }

    fn remote(this: &Rc<RefCell<GitInner>>, action: &str) {
        let weak = Rc::downgrade(this);
        let action = action.to_owned();
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, chinese, upstream_present, remotes) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.chinese,
                    inner
                        .data
                        .get("upstream")
                        .and_then(Value::as_str)
                        .map(|upstream| !upstream.is_empty())
                        .unwrap_or(false),
                    inner
                        .data
                        .get("remotes")
                        .and_then(Value::as_array)
                        .and_then(|remotes| remotes.first())
                        .and_then(Value::as_str)
                        .unwrap_or("origin")
                        .to_owned(),
                )
            };
            let title = {
                let mut chars = action.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            };
            let sure = call3(
                &transport,
                "confirmDialog",
                &JsValue::from_str(&title),
                &JsValue::from_str(&tr(
                    chinese,
                    "Use this branch's configured remote? Git credentials and hooks are used. Pull is \
                     fast-forward only; push never force-pushes.",
                    "使用此分支配置的远程？会使用 Git 凭据和钩子。拉取仅快进；推送绝不强制。",
                )),
                &JsValue::from_str(&title),
            );
            let Ok(sure) = sure else { return };
            let Ok(sure) = await_promise(sure).await else {
                return;
            };
            if !sure.as_bool().unwrap_or(false) {
                return;
            }
            let mut upstream = String::new();
            if action == "push" && !upstream_present {
                let asked = call2(
                    &transport,
                    "askText",
                    &JsValue::from_str("Set upstream"),
                    &JsValue::from_str("Remote name for this branch"),
                );
                let Ok(asked) = asked else { return };
                let Ok(answer) = await_promise(asked).await else {
                    return;
                };
                upstream = answer.as_string().unwrap_or_default();
                if upstream.is_empty() {
                    return;
                }
            }
            let mut extra = serde_json::Map::new();
            extra.insert("confirm".to_owned(), Value::Bool(true));
            if !upstream.is_empty() {
                extra.insert("upstream".to_owned(), Value::String(upstream));
            }
            GitInner::op(&page, &action, extra);
            let _ = remotes;
        });
    }

    fn action(this: &Rc<RefCell<GitInner>>, action: &str, argument: &str) {
        match action {
            "stage" | "unstage" => {
                let paths: Value = serde_json::from_str(argument).unwrap_or(Value::Array(vec![]));
                let mut extra = serde_json::Map::new();
                extra.insert("paths".to_owned(), paths);
                GitInner::op(this, action, extra);
            }
            "discard" => {
                let paths: Value = serde_json::from_str(argument).unwrap_or(Value::Array(vec![]));
                let weak = Rc::downgrade(this);
                let action = action.to_owned();
                spawn_local(async move {
                    let Some(page) = weak.upgrade() else { return };
                    let (transport, chinese) = {
                        let inner = page.borrow();
                        (inner.transport.clone(), inner.chinese)
                    };
                    let list = paths
                        .as_array()
                        .map(|paths| {
                            paths
                                .iter()
                                .filter_map(|path| path.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    let sure = call3(
                        &transport,
                        "confirmDialog",
                        &JsValue::from_str(&tr(
                            chinese,
                            "Discard unstaged changes?",
                            "放弃未暂存的改动？",
                        )),
                        &JsValue::from_str(&list),
                        &JsValue::from_str(&tr(chinese, "Discard", "放弃")),
                    );
                    let Ok(sure) = sure else { return };
                    if await_promise(sure)
                        .await
                        .ok()
                        .and_then(|value| value.as_bool())
                        == Some(true)
                    {
                        let mut extra = serde_json::Map::new();
                        extra.insert("paths".to_owned(), paths);
                        extra.insert("confirm".to_owned(), Value::Bool(true));
                        GitInner::op(&page, &action, extra);
                    }
                });
            }
            "commit" => {
                let weak = Rc::downgrade(this);
                let message = argument.to_owned();
                spawn_local(async move {
                    let Some(page) = weak.upgrade() else { return };
                    let (transport, chinese) = {
                        let inner = page.borrow();
                        (inner.transport.clone(), inner.chinese)
                    };
                    let sure = call3(
                        &transport,
                        "confirmDialog",
                        &JsValue::from_str(&tr(
                            chinese,
                            "Commit staged files?",
                            "提交已暂存文件？",
                        )),
                        &JsValue::from_str(&tr(
                            chinese,
                            "Git hooks and signing run as configured. Only the index is committed.",
                            "Git 钩子和签名按配置执行，只提交暂存区。",
                        )),
                        &JsValue::from_str(&tr(chinese, "Commit", "提交")),
                    );
                    let Ok(sure) = sure else { return };
                    if await_promise(sure)
                        .await
                        .ok()
                        .and_then(|value| value.as_bool())
                        == Some(true)
                    {
                        let mut extra = serde_json::Map::new();
                        extra.insert("message".to_owned(), Value::String(message));
                        GitInner::op(&page, "commit", extra);
                    }
                });
            }
            "switch" => {
                let mut extra = serde_json::Map::new();
                extra.insert("branch".to_owned(), Value::String(argument.to_owned()));
                GitInner::op(this, action, extra);
            }
            "branch-delete" => {
                GitInner::danger_op(
                    this,
                    action,
                    argument,
                    "branch",
                    "Delete branch?",
                    "Only merged branches can be deleted here. Worktrees are kept.",
                    "Delete",
                );
            }
            "merge" => {
                let branch = {
                    let inner = this.borrow();
                    inner
                        .data
                        .get("branch")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                };
                let weak = Rc::downgrade(this);
                let argument = argument.to_owned();
                spawn_local(async move {
                    let Some(page) = weak.upgrade() else { return };
                    let (transport, chinese) = {
                        let inner = page.borrow();
                        (inner.transport.clone(), inner.chinese)
                    };
                    let detail = tr(
                        chinese,
                        &format!("Merge {argument} into {branch}?"),
                        &format!("将 {argument} 合并到 {branch}？"),
                    );
                    let sure = call3(
                        &transport,
                        "confirmDialog",
                        &JsValue::from_str(&tr(chinese, "Merge branch?", "合并分支？")),
                        &JsValue::from_str(&detail),
                        &JsValue::from_str(&tr(chinese, "Merge", "合并")),
                    );
                    let Ok(sure) = sure else { return };
                    if await_promise(sure)
                        .await
                        .ok()
                        .and_then(|value| value.as_bool())
                        == Some(true)
                    {
                        let mut extra = serde_json::Map::new();
                        extra.insert("branch".to_owned(), Value::String(argument));
                        GitInner::op(&page, "merge", extra);
                    }
                });
            }
            "remote-remove" => {
                GitInner::danger_op(
                    this,
                    action,
                    argument,
                    "name",
                    "Remove remote?",
                    "Local branches and commits are kept.",
                    "Remove",
                );
            }
            "worktree-remove" => {
                GitInner::danger_op(
                    this,
                    action,
                    argument,
                    "path",
                    "Remove worktree?",
                    "Only a clean worktree without active conversations can be removed. Git refuses dirty \
                     trees. The branch and history are kept.",
                    "Remove",
                );
            }
            _ => {}
        }
    }

    fn danger_op(
        this: &Rc<RefCell<GitInner>>,
        action: &str,
        argument: &str,
        key: &str,
        title: &str,
        detail: &str,
        confirm: &str,
    ) {
        let weak = Rc::downgrade(this);
        let action = action.to_owned();
        let argument = argument.to_owned();
        let key = key.to_owned();
        let title = title.to_owned();
        let detail = detail.to_owned();
        let confirm = confirm.to_owned();
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, chinese) = {
                let inner = page.borrow();
                (inner.transport.clone(), inner.chinese)
            };
            let sure = call3(
                &transport,
                "confirmDialog",
                &JsValue::from_str(&tr(chinese, &title, &title)),
                &JsValue::from_str(&tr(chinese, &detail, &detail)),
                &JsValue::from_str(&tr(chinese, &confirm, &confirm)),
            );
            let Ok(sure) = sure else { return };
            if await_promise(sure)
                .await
                .ok()
                .and_then(|value| value.as_bool())
                == Some(true)
            {
                let mut extra = serde_json::Map::new();
                extra.insert(key, Value::String(argument));
                extra.insert("confirm".to_owned(), Value::Bool(true));
                GitInner::op(&page, &action, extra);
            }
        });
    }

    fn prompt(this: &Rc<RefCell<GitInner>>, action: &str) {
        let weak = Rc::downgrade(this);
        let action = action.to_owned();
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let transport = page.borrow().transport.clone();
            let ask = |title: &str, detail: &str| {
                call2(
                    &transport,
                    "askText",
                    &JsValue::from_str(title),
                    &JsValue::from_str(detail),
                )
            };
            let Some(asked) = (match action.as_str() {
                "branch" => ask("New branch", "Branch name").ok(),
                "remote-add" => ask("Remote name", "For example: origin").ok(),
                "worktree-add" => ask(
                    "New worktree",
                    "New branch name. The folder is managed under Freehand/worktrees.",
                )
                .ok(),
                _ => None,
            }) else {
                return;
            };
            let Ok(answer) = await_promise(asked).await else {
                return;
            };
            let Some(answer) = answer.as_string() else {
                return;
            };
            if answer.is_empty() {
                return;
            }
            let mut extra = serde_json::Map::new();
            if action == "branch" {
                extra.insert("branch".to_owned(), Value::String(answer));
                GitInner::op(&page, "branch", extra);
            } else if action == "worktree-add" {
                extra.insert("branch".to_owned(), Value::String(answer));
                GitInner::op(&page, "worktree-add", extra);
            } else {
                let url = call2(
                    &transport,
                    "askText",
                    &JsValue::from_str("Remote URL"),
                    &JsValue::from_str("HTTPS or git@host:repository; no embedded passwords."),
                );
                let Ok(url) = url else { return };
                let Ok(url) = await_promise(url).await else {
                    return;
                };
                let Some(url) = url.as_string() else { return };
                if url.is_empty() {
                    return;
                }
                extra.insert("name".to_owned(), Value::String(answer));
                extra.insert("url".to_owned(), Value::String(url));
                extra.insert("confirm".to_owned(), Value::Bool(true));
                GitInner::op(&page, "remote-add", extra);
            }
        });
    }

    fn menu(this: &Rc<RefCell<GitInner>>, anchor: JsValue) {
        let (transport, chinese) = {
            let inner = this.borrow();
            (inner.transport.clone(), inner.chinese)
        };
        let items = js_sys::Array::new();
        for action in ["fetch", "pull", "push"] {
            let entry = js_sys::Array::new();
            let title = {
                let mut chars = action.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            };
            entry.push(&JsValue::from_str(&title));
            let page = this.clone();
            let action = action.to_owned();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    GitInner::remote(&page, &action);
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        {
            let entry = js_sys::Array::new();
            entry.push(&JsValue::from_str(&tr(
                chinese,
                "Open in editor",
                "在编辑器中打开",
            )));
            let transport = transport.clone();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    let _ = call1(&transport, "editor", &JsValue::from_str("."));
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        items.push(&JsValue::from_str("-"));
        for (label, action) in [
            (
                tr(
                    chinese,
                    "Stash (including untracked)",
                    "贮藏（含未跟踪文件）",
                ),
                "stash",
            ),
            (tr(chinese, "Pop stash", "恢复最近的贮藏"), "stash-pop"),
        ] {
            let entry = js_sys::Array::new();
            entry.push(&JsValue::from_str(&label));
            let page = this.clone();
            let action = action.to_owned();
            entry.push(
                &Closure::<dyn FnMut()>::new(move || {
                    GitInner::op(&page, &action, serde_json::Map::new());
                })
                .into_js_value(),
            );
            items.push(&entry);
        }
        let _ = call2(&transport, "popMenu", &anchor, &items);
    }

    fn show(this: &Rc<RefCell<GitInner>>, path: String, staged: bool) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session, untracked) = {
                let inner = page.borrow();
                let untracked = inner
                    .data
                    .get("files")
                    .and_then(Value::as_array)
                    .and_then(|files| files.iter().find(|file| str_of(file, "path") == path))
                    .map(|file| str_of(file, "index") == "?")
                    .unwrap_or(false);
                (inner.transport.clone(), inner.session.clone(), untracked)
            };
            let request = format!(
                "/api/workbench/git-diff?{}",
                query(&[
                    ("session", session),
                    ("path", Some(path.clone())),
                    ("staged", Some(if staged { "1" } else { "0" }.to_owned())),
                    (
                        "untracked",
                        Some(if untracked { "1" } else { "0" }.to_owned())
                    ),
                ])
            );
            let Ok(diff) = api_await(&transport, &request, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else { return };
            let patch = diff.get("patch").and_then(Value::as_str).unwrap_or("");
            let cut = diff.get("cut").and_then(Value::as_bool).unwrap_or(false);
            let mut inner = page.borrow_mut();
            if active(&inner.host) {
                let _ = inner.panel.show_patch(&path, patch, cut, staged);
            }
        });
    }

    fn commit(this: &Rc<RefCell<GitInner>>, revision: String) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session) = {
                let inner = page.borrow();
                (inner.transport.clone(), inner.session.clone())
            };
            let request = format!(
                "/api/workbench/git-commit?{}",
                query(&[("session", session), ("commit", Some(revision))])
            );
            let Ok(found) = api_await(&transport, &request, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else { return };
            let patch = found.get("patch").and_then(Value::as_str).unwrap_or("");
            let cut = found.get("cut").and_then(Value::as_bool).unwrap_or(false);
            let mut inner = page.borrow_mut();
            if active(&inner.host) {
                let _ = inner.panel.show_commit_patch(patch, cut);
            }
        });
    }
}

// ---- Skills ---------------------------------------------------------------------------------------------

pub struct SkillsPage {
    _inner: Rc<RefCell<SkillsInner>>,
}

struct SkillsInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    panel: crate::workbench_settings_wasm::SkillsPanel,
    mounted: bool,
}

impl SkillsPage {
    pub fn new(
        host: Element,
        transport: JsValue,
        chinese: bool,
        data: Value,
    ) -> Result<Self, JsValue> {
        let mut panel = crate::workbench_settings_wasm::SkillsPanel::new();
        panel.load(&serde_json::to_string(&data).unwrap_or_default())?;
        let inner = Rc::new(RefCell::new(SkillsInner {
            host,
            transport,
            chinese,
            panel,
            mounted: false,
        }));
        SkillsInner::mount(&inner);
        Ok(SkillsPage { _inner: inner })
    }
}

fn skills_transport(
    weak: std::rc::Weak<RefCell<SkillsInner>>,
    shell_transport: JsValue,
) -> JsValue {
    let object = js_sys::Object::new();
    let set = |name: &str, value: JsValue| {
        let _ = Reflect::set(&object, &JsValue::from_str(name), &value);
    };
    {
        let shell = shell_transport.clone();
        set(
            "icon",
            Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |name: JsValue| {
                icon(&shell, &name.as_string().unwrap_or_default())
                    .map(JsValue::from)
                    .unwrap_or(JsValue::NULL)
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "import",
            Closure::<dyn FnMut()>::new(move || {
                if let Some(inner) = weak.upgrade() {
                    SkillsInner::import(&inner);
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "edit",
            Closure::<dyn FnMut(JsValue, JsValue)>::new(move |name: JsValue, text: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let mut inner = inner.borrow_mut();
                    let _ = inner.panel.set_editor(
                        &name.as_string().unwrap_or_default(),
                        &text.as_string().unwrap_or_default(),
                    );
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "cancel",
            Closure::<dyn FnMut()>::new(move || {
                if let Some(inner) = weak.upgrade() {
                    let mut inner = inner.borrow_mut();
                    let _ = inner.panel.close_editor();
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "remove",
            Closure::<dyn FnMut(JsValue)>::new(move |name: JsValue| {
                let Some(inner) = weak.upgrade() else { return };
                let (transport, chinese) = {
                    let inner = inner.borrow();
                    (inner.transport.clone(), inner.chinese)
                };
                let name = name.as_string().unwrap_or_default();
                spawn_local(async move {
                    let sure = call3(
                        &transport,
                        "confirmDialog",
                        &JsValue::from_str("Remove skill?"),
                        &JsValue::from_str(&name),
                        &JsValue::from_str(&tr(chinese, "Remove", "移除")),
                    );
                    let Ok(sure) = sure else { return };
                    if await_promise(sure)
                        .await
                        .ok()
                        .and_then(|value| value.as_bool())
                        != Some(true)
                    {
                        return;
                    }
                    let mut body = serde_json::Map::new();
                    body.insert("name".to_owned(), Value::String(name));
                    body.insert("remove".to_owned(), Value::Bool(true));
                    body.insert("confirm".to_owned(), Value::Bool(true));
                    if api_await(
                        &transport,
                        "/api/workbench/skill",
                        Some(Value::Object(body)),
                    )
                    .await
                    .is_ok()
                    {
                        page_open(&transport, "skills");
                    }
                });
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "error",
            Closure::<dyn FnMut(JsValue)>::new(move |message: JsValue| {
                if let Some(inner) = weak.upgrade() {
                    let transport = inner.borrow().transport.clone();
                    let _ = call1(&transport, "toast", &message);
                }
            })
            .into_js_value(),
        );
    }
    {
        let weak = weak.clone();
        set(
            "save",
            Closure::<dyn FnMut(JsValue, JsValue, JsValue, JsValue)>::new(
                move |name: JsValue, text: JsValue, exists: JsValue, editing: JsValue| {
                    let Some(inner) = weak.upgrade() else { return };
                    let (transport, chinese) = {
                        let inner = inner.borrow();
                        (inner.transport.clone(), inner.chinese)
                    };
                    let name = name.as_string().unwrap_or_default();
                    let text = text.as_string().unwrap_or_default();
                    let exists = exists.as_bool().unwrap_or(false);
                    let editing = editing.as_bool().unwrap_or(false);
                    spawn_local(async move {
                        if exists && !editing {
                            let sure = call3(
                                &transport,
                                "confirmDialog",
                                &JsValue::from_str(&tr(chinese, "Replace skill?", "替换技能？")),
                                &JsValue::from_str(&tr(
                                    chinese,
                                    "New conversations can discover these instructions.",
                                    "新会话可以发现这些指令。",
                                )),
                                &JsValue::from_str(&tr(chinese, "Replace", "替换")),
                            );
                            let Ok(sure) = sure else { return };
                            if await_promise(sure)
                                .await
                                .ok()
                                .and_then(|value| value.as_bool())
                                != Some(true)
                            {
                                return;
                            }
                        }
                        let mut body = serde_json::Map::new();
                        body.insert("name".to_owned(), Value::String(name));
                        body.insert("text".to_owned(), Value::String(text));
                        body.insert("replace".to_owned(), Value::Bool(editing || exists));
                        if api_await(
                            &transport,
                            "/api/workbench/skill",
                            Some(Value::Object(body)),
                        )
                        .await
                        .is_ok()
                        {
                            page_open(&transport, "skills");
                            let _ = call1(
                                &transport,
                                "toast",
                                &JsValue::from_str(&tr(chinese, "Skill saved", "技能已保存")),
                            );
                        }
                    });
                },
            )
            .into_js_value(),
        );
    }
    object.into()
}

impl SkillsInner {
    fn mount(this: &Rc<RefCell<SkillsInner>>) {
        let weak = Rc::downgrade(this);
        let (host, transport, chinese) = {
            let inner = this.borrow();
            (inner.host.clone(), inner.transport.clone(), inner.chinese)
        };
        let object = skills_transport(weak, transport);
        if let Ok(mut inner) = this.try_borrow_mut()
            && inner.panel.mount(host, chinese, object).is_ok()
        {
            inner.mounted = true;
        }
    }

    fn import(this: &Rc<RefCell<SkillsInner>>) {
        let weak = Rc::downgrade(this);
        let (document, chinese) = {
            let inner = this.borrow();
            (inner.host.owner_document(), inner.chinese)
        };
        let Some(document) = document else { return };
        let input = input_box(&document, "", "file", "");
        let _ = input.set_attribute("accept", ".md,text/markdown");
        let _ = input.set_attribute("aria-label", "Import SKILL.md");
        let _ = input.set_attribute("hidden", "hidden");
        document.body().expect("a body").append_child(&input).ok();
        let weak_for_change = weak.clone();
        let input_for_change = input.clone();
        crate::workbench_dom::once_event(&input, "change", move |_| {
            let Some(page) = weak_for_change.upgrade() else {
                return;
            };
            let files = Reflect::get(&input_for_change, &JsValue::from_str("files"))
                .ok()
                .and_then(|value| value.dyn_into::<web_sys::FileList>().ok());
            let Some(file) = files.and_then(|files| files.get(0)) else {
                return;
            };
            if file.size() > 1_000_000.0 {
                let (transport, _) = {
                    let inner = page.borrow();
                    (inner.transport.clone(), inner.chinese)
                };
                let _ = call1(
                    &transport,
                    "toast",
                    &JsValue::from_str(&tr(
                        chinese,
                        "Skill files are limited to 1 MB.",
                        "技能文件限制为 1 MB。",
                    )),
                );
                return;
            }
            let text = Reflect::get(&file, &JsValue::from_str("text"))
                .ok()
                .and_then(|value| value.dyn_into::<Function>().ok());
            let Some(text) = text else { return };
            let Ok(promise) = text.call0(&file) else {
                return;
            };
            let name = file.name();
            spawn_local(async move {
                let Ok(content) = await_promise(promise).await else {
                    return;
                };
                let content = content.as_string().unwrap_or_default();
                let Some(page) = weak_for_change.upgrade() else {
                    return;
                };
                let import_name = crate::workbench_settings::import_name(&name, &content);
                let mut inner = page.borrow_mut();
                let _ = inner.panel.set_editor(&import_name, &content);
            });
            input_for_change.remove();
        });
        let _ = input
            .dyn_ref::<web_sys::HtmlElement>()
            .map(|node| node.click());
    }
}

// ---- Models and connections -----------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ModelsView {
    pub open: Option<String>,
    pub open_set: bool,
    pub adding: Option<String>,
    pub advanced: Option<String>,
    pub pending_default: Option<String>,
    pub replacing: bool,
}

pub type ModelsState = Rc<RefCell<ModelsView>>;

#[derive(Clone, Debug, Default)]
struct ConnectionCheck {
    pending: bool,
    models: Vec<String>,
    metadata: Value,
    error: Option<String>,
}

pub struct ModelsPage {
    _inner: Rc<RefCell<ModelsInner>>,
}

struct ModelsInner {
    host: Element,
    transport: JsValue,
    chinese: bool,
    session: Option<String>,
    view: ModelsState,
    data: Value,
    advanced: Value,
    checks: std::collections::BTreeMap<String, ConnectionCheck>,
    listeners: Listeners,
    removed_model_limits: std::collections::BTreeSet<String>,
    limit_metadata: std::collections::BTreeMap<String, Value>,
    manual_limits: std::collections::BTreeSet<String>,
    scoped_limits: std::collections::BTreeSet<String>,
    automatic_limits: std::collections::BTreeMap<String, String>,
    limits_revision: u64,
}

fn connection_service<'a>(preset: &'a Value, profile: &Value) -> Option<&'a Value> {
    let items = profile
        .get("config")
        .and_then(|config| config.get("gateway"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if items {
        return None;
    }
    let presets = preset.get("presets").and_then(Value::as_array)?;
    let name = str_of(profile, "name");
    let config = profile.get("config").cloned().unwrap_or(Value::Null);
    presets
        .iter()
        .find(|candidate| str_of(candidate, "name") == name)
        .or_else(|| {
            presets.iter().find(|candidate| {
                str_of(candidate, "id") != "custom"
                    && str_of(candidate, "api_base") == str_of(&config, "api_base")
                    && str_of(candidate, "provider") == str_of(&config, "provider")
                    && (str_of(candidate, "auth") == "chatgpt")
                        == (str_of(&config, "auth") == "chatgpt")
            })
        })
}

fn preset_for_id<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data.get("presets")?
        .as_array()?
        .iter()
        .find(|preset| str_of(preset, "id") == id)
}

fn profile_state(profile: &Value, chinese: bool) -> (String, String) {
    let ready = profile
        .get("credential")
        .and_then(|credential| credential.get("ready"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if ready {
        return ("ok".to_owned(), tr(chinese, "Ready", "可以使用"));
    }
    let config = profile.get("config").cloned().unwrap_or(Value::Null);
    let signs = str_of(&config, "provider") == "copilot" || str_of(&config, "auth") == "chatgpt";
    if signs {
        (
            "warn".to_owned(),
            tr(chinese, "Needs you to sign in", "需要登录"),
        )
    } else {
        (
            "warn".to_owned(),
            tr(chinese, "Needs an API key", "需要 API 密钥"),
        )
    }
}

fn model_text(transport: &JsValue, id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    let label = call1_string(transport, "modelLabel", id);
    let source = call1_string(transport, "modelSource", id);
    [label, source]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn brand_tile(transport: &JsValue, names: &[String], initial: &str) -> Element {
    let array = js_sys::Array::new();
    for name in names {
        array.push(&JsValue::from_str(name));
    }
    call2(
        transport,
        "brandTile",
        &array.into(),
        &JsValue::from_str(initial),
    )
    .ok()
    .and_then(|value| value.dyn_into::<Element>().ok())
    .unwrap_or_else(|| {
        document()
            .expect("a document")
            .create_element("span")
            .expect("a span")
    })
}

fn service_tile(transport: &JsValue, id: &str, initial: &str) -> Element {
    call2(
        transport,
        "serviceTile",
        &JsValue::from_str(id),
        &JsValue::from_str(initial),
    )
    .ok()
    .and_then(|value| value.dyn_into::<Element>().ok())
    .unwrap_or_else(|| {
        document()
            .expect("a document")
            .create_element("span")
            .expect("a span")
    })
}

impl ModelsPage {
    pub async fn load(
        host: Element,
        transport: JsValue,
        chinese: bool,
        session: Option<String>,
        view: ModelsState,
    ) -> Result<Self, JsValue> {
        let path = format!(
            "/api/workbench/connections?{}",
            query(&[("session", session.clone())])
        );
        let data = api_await(&transport, &path, None).await?;
        let advanced = api_await(&transport, "/api/workbench/advanced", None)
            .await
            .unwrap_or(Value::Null);
        let inner = Rc::new(RefCell::new(ModelsInner {
            host,
            transport,
            chinese,
            session,
            view,
            data,
            advanced,
            checks: Default::default(),
            listeners: Listeners::default(),
            removed_model_limits: Default::default(),
            limit_metadata: Default::default(),
            manual_limits: Default::default(),
            scoped_limits: Default::default(),
            automatic_limits: Default::default(),
            limits_revision: 0,
        }));
        ModelsInner::draw(&inner);
        Ok(ModelsPage { _inner: inner })
    }
}

impl ModelsInner {
    fn draw(this: &Rc<RefCell<ModelsInner>>) {
        let mut inner = this.borrow_mut();
        let Some(document) = inner.host.owner_document() else {
            return;
        };
        inner.listeners.clear();
        let chinese = inner.chinese;
        let transport = inner.transport.clone();
        let session = inner.session.clone();
        let data = inner.data.clone();
        let view = inner.view.borrow().clone();
        let active_id = str_of(&data, "active");
        let advanced_id = match view.advanced.as_deref() {
            Some("active") => Some(active_id.clone()),
            Some(id) => Some(id.to_owned()),
            None => None,
        }
        .filter(|id| !id.is_empty());
        if let Some(id) = advanced_id {
            drop(inner);
            draw_connection_editor(this, &id);
            return;
        }
        inner.host.set_class_name("workbench models-simple");
        inner.host.replace_children_with_node_0();
        let items = data
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let active = str_of(&data, "active");
        if !view.open_set {
            let first = items
                .iter()
                .find(|profile| str_of(profile, "id") == active)
                .filter(|profile| {
                    profile
                        .get("credential")
                        .and_then(|credential| credential.get("ready"))
                        .and_then(Value::as_bool)
                        != Some(true)
                });
            inner.view.borrow_mut().open = first.map(|profile| str_of(profile, "id"));
            inner.view.borrow_mut().open_set = true;
            if !items.iter().any(|profile| {
                profile
                    .get("credential")
                    .and_then(|credential| credential.get("ready"))
                    .and_then(Value::as_bool)
                    == Some(true)
            }) && inner.view.borrow().adding.is_none()
            {
                inner.view.borrow_mut().adding = Some("pick".to_owned());
            }
        }
        let hero = element(&document, "div", "models-hero");
        let current = items
            .iter()
            .find(|profile| str_of(profile, "id") == active)
            .cloned();
        if let Some(current) = current {
            let (tone, said) = profile_state(&current, chinese);
            let id = str_of(current.get("config").unwrap_or(&Value::Null), "model");
            let id = if id.is_empty() {
                str_of(&current, "default_model")
            } else {
                id
            };
            let what = element(&document, "div", "what");
            let _ = what.append_child(&text_node(
                &document,
                "span",
                "eyebrow",
                &tr(chinese, "New conversations use", "新会话将使用"),
            ));
            let title = text_node(
                &document,
                "b",
                "raw",
                &if id.is_empty() {
                    str_of(&current, "name")
                } else {
                    call1_string(&transport, "modelLabel", &id)
                },
            );
            let _ = title.set_attribute("title", &id);
            let _ = what.append_child(&title);
            let _ = what.append_child(&text_node(
                &document,
                "span",
                &format!("status {tone}"),
                &[
                    str_of(&current, "name"),
                    call1_string(&transport, "modelSource", &id),
                    said,
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            ));
            let initial = {
                let name = str_of(&current, "name");
                name.trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>())
                    .unwrap_or_else(|| "?".to_owned())
            };
            let tile = brand_tile(&transport, std::slice::from_ref(&id), &initial);
            let _ = tile.class_list().add_1("large");
            let _ = hero.append_child(&tile);
            let _ = hero.append_child(&what);
        } else {
            let _ = hero.append_child(&text_node(
                &document,
                "div",
                "what",
                &tr(
                    chinese,
                    "No model is set up yet. Pick a service below to start.",
                    "还没有可用的模型。在下面选择一个服务开始。",
                ),
            ));
        }
        let _ = inner.host.append_child(&hero);
        let adding = view.adding.clone();
        if let Some(adding) = adding {
            drop(inner);
            draw_adding(this, &adding);
            return;
        }
        let add = button(
            &document,
            &tr(chinese, "Add connection", "添加连接"),
            "btn quiet-btn",
        );
        if let Some(icon) = icon(&transport, "plus") {
            let _ = add.prepend_with_node_1(&icon);
        }
        let page = this.clone();
        once_click(&add, move || {
            page.borrow_mut().view.borrow_mut().adding = Some("pick".to_owned());
            ModelsInner::draw(&page);
        });
        let _ = inner.host.append_child(&heading(
            &document,
            &tr(chinese, "Your connections", "你的连接"),
            &[add],
        ));
        for profile in &items {
            let id = str_of(profile, "id");
            let open = view.open.as_deref() == Some(id.as_str());
            let is_default = !id.is_empty() && id == active;
            let line = element(&document, "div", "card svc model-conn");
            let _ = line.set_attribute("data-connection", &id);
            let _ = line.set_attribute("tabindex", "0");
            let _ = line.set_attribute("role", "button");
            let _ = line.set_attribute("aria-expanded", if open { "true" } else { "false" });
            let (tone, said) = profile_state(profile, chinese);
            let what = element(&document, "div", "what");
            let name = text_node(&document, "b", "raw", &str_of(profile, "name"));
            let _ = what.append_child(&name);
            let sub = element(&document, "span", "svc-line");
            let config = profile.get("config").cloned().unwrap_or(Value::Null);
            let model = {
                let model = str_of(&config, "model");
                if model.is_empty() {
                    str_of(profile, "default_model")
                } else {
                    model
                }
            };
            let detail = text_node(
                &document,
                "span",
                "svc-detail",
                &model_text(&transport, &model),
            );
            let _ = detail.set_attribute("title", &model);
            let _ = sub.append_child(&detail);
            let _ = sub.append_child(&text_node(
                &document,
                "span",
                &format!("state {tone}"),
                &said,
            ));
            let _ = what.append_child(&sub);
            let service = connection_service(&data, profile);
            let initial = {
                let name = str_of(profile, "name");
                name.trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>())
                    .unwrap_or_else(|| "?".to_owned())
            };
            let mark = if str_of(&config, "gateway") == "true" {
                brand_tile(&transport, &[], &initial)
            } else if let Some(service) = service {
                service_tile(&transport, &str_of(service, "id"), &initial)
            } else {
                let names: Vec<String> =
                    [str_of(&config, "model"), str_of(profile, "default_model")]
                        .into_iter()
                        .filter(|name| !name.is_empty())
                        .collect();
                brand_tile(&transport, &names, &initial)
            };
            let _ = line.append_child(&mark);
            let _ = line.append_child(&what);
            if is_default {
                let badge = element(&document, "span", "svc-default");
                if let Some(icon) = icon(&transport, "check") {
                    let _ = badge.append_child(&icon);
                }
                let _ = badge.append_child(&text_node(
                    &document,
                    "span",
                    "",
                    &tr(chinese, "Default", "默认"),
                ));
                let _ = badge.set_attribute(
                    "title",
                    &tr(
                        chinese,
                        "New conversations use this connection",
                        "新会话使用这个连接",
                    ),
                );
                let _ = line.append_child(&badge);
            } else {
                let make_default = button(
                    &document,
                    &tr(chinese, "Make default", "设为默认"),
                    "btn reveal",
                );
                let page = this.clone();
                let id = id.clone();
                once_click(&make_default, move || {
                    let page = page.clone();
                    let id = id.clone();
                    spawn_local(async move {
                        let transport = page.borrow().transport.clone();
                        let mut body = serde_json::Map::new();
                        body.insert("id".to_owned(), Value::String(id.clone()));
                        body.insert("operation".to_owned(), Value::String("activate".to_owned()));
                        if let Some(session) = page.borrow().session.clone() {
                            body.insert("session".to_owned(), Value::String(session));
                        }
                        if api_await(
                            &transport,
                            "/api/workbench/connection",
                            Some(Value::Object(body)),
                        )
                        .await
                        .is_ok()
                        {
                            let _ = call0(&transport, "loadOverview");
                            ModelsInner::reload(&page);
                        }
                    });
                });
                let _ = line.append_child(&make_default);
            }
            let chevron = icon(&transport, "down")
                .unwrap_or_else(|| document.create_element("span").expect("a span"));
            let _ = chevron.class_list().add_1("chevron");
            let _ = line.append_child(&chevron);
            let page = this.clone();
            let line_click = line.clone();
            let id_click = id.clone();
            once_click(&line, move || {
                let target = line_click.clone();
                let _ = target;
                let inner = page.borrow_mut();
                let view = inner.view.clone();
                let mut view = view.borrow_mut();
                view.open = if open { None } else { Some(id_click.clone()) };
                view.replacing = false;
                view.open_set = true;
                drop(view);
                drop(inner);
                ModelsInner::draw(&page);
            });
            let page = this.clone();
            let line_key = line.clone();
            let id_key = id.clone();
            let _ = inner.listeners.keydown(&line, move |event| {
                if event.target().as_ref() == Some(line_key.as_ref())
                    && (event.key() == "Enter" || event.key() == " ")
                {
                    event.prevent_default();
                    let inner = page.borrow_mut();
                    let view = inner.view.clone();
                    let mut view = view.borrow_mut();
                    view.open = if open { None } else { Some(id_key.clone()) };
                    view.replacing = false;
                    view.open_set = true;
                    drop(view);
                    drop(inner);
                    ModelsInner::draw(&page);
                }
            });
            let _ = inner.host.append_child(&line);
            if open {
                let _ = line.class_list().add_1("open");
                drop(inner);
                draw_details(this, profile, is_default);
                inner = this.borrow_mut();
            }
        }
        let _ = session;
    }

    fn reload(this: &Rc<RefCell<ModelsInner>>) {
        let weak = Rc::downgrade(this);
        spawn_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let (transport, session) = {
                let inner = page.borrow();
                (inner.transport.clone(), inner.session.clone())
            };
            let path = format!(
                "/api/workbench/connections?{}",
                query(&[("session", session)])
            );
            let Ok(data) = api_await(&transport, &path, None).await else {
                return;
            };
            let Some(page) = weak.upgrade() else { return };
            page.borrow_mut().data = data;
            ModelsInner::draw(&page);
        });
    }
}

fn discovery_message(code: &str, chinese: bool) -> String {
    let (en, zh) = match code {
        "discovery_unauthorized" => (
            "Authentication failed (HTTP 401). Check the API key or sign in again.",
            "认证失败（HTTP 401），请检查 API 密钥或重新登录。",
        ),
        "discovery_forbidden" => (
            "Access denied (HTTP 403). Check the credentials' permissions.",
            "访问被拒绝（HTTP 403），请检查凭据权限。",
        ),
        "discovery_unsupported" => (
            "No model list endpoint was found or it is unsupported. Check the address; a model ID can still be typed.",
            "未找到模型列表接口或接口不受支持，请检查地址；仍可手动填写模型 ID。",
        ),
        "discovery_timeout" => (
            "The connection check timed out. Try again later.",
            "连接检查超时，可稍后重试。",
        ),
        "discovery_credentials" => (
            "Credentials are unavailable. Check the key variable or sign in again.",
            "凭据不可用，请检查密钥变量或重新登录。",
        ),
        "discovery_signin" => (
            "The sign-in could not be refreshed. Check the network or sign in again.",
            "无法刷新登录，请检查网络或重新登录。",
        ),
        "discovery_network" => (
            "The service could not be reached. Check the address, network and TLS certificate.",
            "无法访问服务，请检查地址、网络和 TLS 证书。",
        ),
        _ => (
            "The model list could not be loaded; the service may not support it. A model ID can still be typed.",
            "无法加载模型列表，服务可能不支持此功能；仍可手动填写模型 ID。",
        ),
    };
    tr(chinese, en, zh)
}

fn draw_adding(this: &Rc<RefCell<ModelsInner>>, preset_id: &str) {
    let document = match this.borrow().host.owner_document() {
        Some(document) => document,
        None => return,
    };
    let (data, transport, chinese) = {
        let inner = this.borrow();
        (inner.data.clone(), inner.transport.clone(), inner.chinese)
    };
    let items = data
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cancel = if items.is_empty() {
        None
    } else {
        let page = this.clone();
        let cancel = button(&document, &tr(chinese, "Cancel", "取消"), "btn quiet-btn");
        once_click(&cancel, move || {
            page.borrow_mut().view.borrow_mut().adding = None;
            ModelsInner::draw(&page);
        });
        Some(cancel)
    };
    if preset_id == "pick" {
        let presets = data
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut ordered: Vec<Value> = Vec::new();
        for id in ["chatgpt"] {
            if let Some(preset) = presets.iter().find(|preset| str_of(preset, "id") == id) {
                ordered.push(preset.clone());
            }
        }
        for preset in &presets {
            let id = str_of(preset, "id");
            if !["chatgpt", "custom", "ollama", "lmstudio"].contains(&id.as_str()) {
                ordered.push(preset.clone());
            }
        }
        for id in ["ollama", "lmstudio", "custom"] {
            if let Some(preset) = presets.iter().find(|preset| str_of(preset, "id") == id) {
                ordered.push(preset.clone());
            }
        }
        let mut tools = Vec::new();
        if let Some(cancel) = cancel {
            tools.push(cancel);
        }
        let host = this.borrow().host.clone();
        let _ = host.append_child(&heading(
            &document,
            &tr(chinese, "Add a connection", "添加连接"),
            &tools,
        ));
        let _ = host.append_child(&text_node(
            &document,
            "p",
            "lede",
            &tr(
                chinese,
                "Choose the service you have an account with.",
                "选择你有账户的服务。",
            ),
        ));
        let grid = element(&document, "div", "service-grid");
        for preset in ordered {
            let id = str_of(&preset, "id");
            let tile = button(&document, "", "service-tile");
            let _ = tile.set_attribute("data-service", &id);
            let hint = if id == "copilot" {
                tr(
                    chinese,
                    "Your Copilot subscription, official SDK",
                    "Copilot 订阅，官方 SDK",
                )
            } else if id == "chatgpt" {
                tr(
                    chinese,
                    "Your ChatGPT plan, no key",
                    "用 ChatGPT 订阅，无需密钥",
                )
            } else if ["ollama", "lmstudio"].contains(&id.as_str()) {
                tr(chinese, "Runs on this computer", "在本机运行")
            } else if id == "custom" {
                tr(chinese, "Any compatible endpoint", "任意兼容接口")
            } else {
                tr(chinese, "API key", "API 密钥")
            };
            let words = element(&document, "span", "words");
            let name = if id == "chatgpt" {
                "ChatGPT".to_owned()
            } else {
                str_of(&preset, "name").replace(" (local)", "")
            };
            let _ = words.append_child(&text_node(&document, "b", "", &name));
            let _ = words.append_child(&text_node(&document, "span", "", &hint));
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default();
            let mark = if id == "custom" {
                brand_tile(&transport, &[], &initial)
            } else {
                service_tile(&transport, &id, &initial)
            };
            let _ = tile.append_child(&mark);
            let _ = tile.append_child(&words);
            let page = this.clone();
            let id = id.clone();
            once_click(&tile, move || {
                page.borrow_mut().view.borrow_mut().adding = Some(id.clone());
                ModelsInner::draw(&page);
            });
            let _ = grid.append_child(&tile);
        }
        let _ = host.append_child(&grid);
        return;
    }
    let Some(preset) = preset_for_id(&data, preset_id).cloned() else {
        return;
    };
    let (host, transport, chinese) = {
        let inner = this.borrow();
        (inner.host.clone(), inner.transport.clone(), inner.chinese)
    };
    let back = button(
        &document,
        &tr(chinese, "Other services", "选择其他服务"),
        "btn quiet-btn back-link",
    );
    if let Some(icon) = icon(&transport, "back") {
        let _ = back.prepend_with_node_1(&icon);
    }
    let page = this.clone();
    once_click(&back, move || {
        page.borrow_mut().view.borrow_mut().adding = Some("pick".to_owned());
        ModelsInner::draw(&page);
    });
    let name = if preset_id == "chatgpt" {
        "ChatGPT".to_owned()
    } else if preset_id == "custom" {
        String::new()
    } else {
        str_of(&preset, "name")
    };
    let mut tools = vec![back];
    if let Some(cancel) = cancel {
        tools.push(cancel);
    }
    let _ = host.append_child(&heading(
        &document,
        &tr(
            chinese,
            &format!(
                "Connect {}",
                if name.is_empty() {
                    "a compatible service"
                } else {
                    &name
                }
            ),
            &format!(
                "连接{}",
                if name.is_empty() {
                    "兼容服务".to_owned()
                } else {
                    name.clone()
                }
            ),
        ),
        &tools,
    ));
    let config = preset
        .get("config")
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()));
    let named = input_box(
        &document,
        &name,
        "text",
        &tr(chinese, "e.g. Work gateway", "例如：工作网关"),
    );
    let _ = named.set_attribute("aria-label", &tr(chinese, "Name", "名称"));
    let mut fields: Vec<(&str, Element)> = Vec::new();
    if preset_id == "custom" {
        let _ = host.append_child(&card(
            &document,
            &tr(chinese, "Name", "名称"),
            &tr(chinese, "How it is listed here.", "在列表中显示的名称。"),
            std::slice::from_ref(&named),
        ));
        let address = input_box(&document, "", "url", "https://…/v1");
        let _ = address.set_attribute("aria-label", &tr(chinese, "Address", "地址"));
        let _ = host.append_child(&card(
            &document,
            &tr(chinese, "Address", "地址"),
            &tr(
                chinese,
                "The service's API address, usually ending in /v1.",
                "服务的 API 地址，通常以 /v1 结尾。",
            ),
            std::slice::from_ref(&address),
        ));
        fields.push(("api_base", address));
        let provider = str_of(&config, "provider");
        let speaks = element(&document, "div", "seg");
        for (value, label) in [
            (
                "openai-chat",
                tr(chinese, "OpenAI compatible", "OpenAI 兼容"),
            ),
            ("anthropic", "Anthropic".to_owned()),
        ] {
            let button = button(&document, &label, if provider == value { "on" } else { "" });
            let _ = button.set_attribute("data-value", value);
            let _ = speaks.append_child(&button);
        }
        let _ = host.append_child(&card(
            &document,
            &tr(chinese, "Speaks", "接口类型"),
            "",
            &[speaks],
        ));
    } else if str_of(&config, "auth") == "none" {
        let address = input_box(
            &document,
            &str_of(&config, "api_base"),
            "url",
            "http://localhost…",
        );
        let _ = address.set_attribute("aria-label", &tr(chinese, "Address", "地址"));
        let _ = host.append_child(&card(
            &document,
            &tr(chinese, "Address", "地址"),
            &tr(
                chinese,
                "Where it runs on this computer.",
                "它在本机运行的地址。",
            ),
            std::slice::from_ref(&address),
        ));
        fields.push(("api_base", address));
    }
    let key = input_box(
        &document,
        "",
        "password",
        &tr(chinese, "Paste your API key", "粘贴 API 密钥"),
    );
    let _ = key.set_attribute("autocomplete", "new-password");
    let _ = key.set_attribute("aria-label", "API key");
    if str_of(&config, "auth") == "api_key" {
        let env = str_of(&config, "api_key_env");
        let known = items.iter().any(|profile| {
            str_of(profile.get("config").unwrap_or(&Value::Null), "api_key_env") == env
                && profile
                    .get("credential")
                    .and_then(|credential| credential.get("ready"))
                    .and_then(Value::as_bool)
                    == Some(true)
        });
        let detail = if known {
            tr(
                chinese,
                "Already on this computer; leave empty to use it.",
                "本机已有这个服务的密钥，留空即可使用。",
            )
        } else {
            tr(
                chinese,
                &format!(
                    "From your {} account.",
                    if name.is_empty() { "service" } else { &name }
                ),
                &format!(
                    "在你的{}账户中获取。",
                    if name.is_empty() { "服务" } else { &name }
                ),
            )
        };
        let _ = host.append_child(&card(
            &document,
            &tr(chinese, "API key", "API 密钥"),
            &detail,
            std::slice::from_ref(&key),
        ));
    }
    let as_default = Rc::new(std::cell::Cell::new(true));
    let as_default_flag = as_default.clone();
    let default_toggle = toggle(
        &document,
        true,
        &tr(chinese, "Use for new conversations", "用于新会话"),
        &mut this.borrow_mut().listeners,
        move |on| as_default_flag.set(on),
    );
    let _ = host.append_child(&card(
        &document,
        &tr(chinese, "Use for new conversations", "用于新会话"),
        "",
        &[default_toggle],
    ));
    let create = button(
        &document,
        &tr(chinese, "Add connection", "添加连接"),
        "btn ink",
    );
    let page = this.clone();
    let preset_next = preset.clone();
    let preset_id = preset_id.to_owned();
    let fields_for_create: Vec<(&'static str, Element)> = fields
        .iter()
        .map(|(name, node)| (*name, node.clone()))
        .collect();
    let named = named.clone();
    let key = key.clone();
    let page_create = page.clone();
    let as_default_create = as_default.clone();
    let preset_create = preset_id.clone();
    let preset_next_create = preset_next.clone();
    let fields_create = fields_for_create.clone();
    let named_create = named.clone();
    let key_create = key.clone();
    once_click(&create, move || {
        let page = page_create.clone();
        let as_default_now = as_default_create.get();
        let preset = preset_next_create.clone();
        let preset_id = preset_create.clone();
        let fields = fields_create.clone();
        let named = named_create.clone();
        let key = key_create.clone();
        spawn_local(async move {
            let (transport, chinese, data, session) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.chinese,
                    inner.data.clone(),
                    inner.session.clone(),
                )
            };
            let mut config = preset
                .get("config")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            if preset_id == "custom" {
                let speaks = page
                    .borrow()
                    .host
                    .query_selector(".seg .on")
                    .ok()
                    .flatten()
                    .and_then(|node| node.get_attribute("data-value"))
                    .unwrap_or_else(|| "openai-chat".to_owned());
                if let Some(object) = config.as_object_mut() {
                    object.insert("provider".to_owned(), Value::String(speaks));
                }
            }
            for (name, node) in fields {
                let typed = value_of(&node);
                if !typed.trim().is_empty()
                    && let Some(object) = config.as_object_mut()
                {
                    object.insert(name.to_owned(), Value::String(typed.trim().to_owned()));
                }
            }
            if preset_id == "custom" {
                let base = config
                    .get("api_base")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if base.is_empty() {
                    let _ = call1(
                        &transport,
                        "notice",
                        &JsValue::from_str(&tr(
                            chinese,
                            "Enter the service's address.",
                            "请填写服务地址。",
                        )),
                    );
                    return;
                }
                if let Some(object) = config.as_object_mut() {
                    object.insert(
                        "auth".to_owned(),
                        Value::String(if value_of(&key).trim().is_empty() {
                            "none".into()
                        } else {
                            "api_key".into()
                        }),
                    );
                }
            }
            let service = connection_service(&data, &preset);
            let unfinished = (preset_id != "custom")
                .then(|| {
                    data.get("items")
                        .and_then(Value::as_array)
                        .and_then(|items| {
                            items.iter().find(|profile| {
                                service
                                    .map(|service| {
                                        str_of(service, "id") == str_of(profile, "preset")
                                    })
                                    .unwrap_or(false)
                                    && profile
                                        .get("credential")
                                        .and_then(|credential| credential.get("ready"))
                                        .and_then(Value::as_bool)
                                        != Some(true)
                            })
                        })
                        .cloned()
                })
                .flatten();
            let later = as_default_now
                && config
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                && ["ollama", "lmstudio", "custom"].contains(&preset_id.as_str());
            let taken: Vec<String> = data
                .get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|profile| str_of(profile, "name"))
                        .collect()
                })
                .unwrap_or_default();
            let proposed = if value_of(&named).trim().is_empty() {
                if name.is_empty() {
                    "Custom".to_owned()
                } else {
                    name.clone()
                }
            } else {
                value_of(&named).trim().to_owned()
            };
            let unique =
                crate::workbench_settings::unique_name(taken.iter().map(String::as_str), &proposed);
            let mut body = serde_json::Map::new();
            if let Some(session) = session {
                body.insert("session".to_owned(), Value::String(session));
            }
            if let Some(unfinished) = unfinished {
                body.insert("id".to_owned(), Value::String(str_of(&unfinished, "id")));
                body.insert(
                    "name".to_owned(),
                    Value::String(str_of(&unfinished, "name")),
                );
                let merged = unfinished
                    .get("config")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let mut merged = merged;
                if let Some(object) = config.as_object() {
                    for (key, value) in object {
                        merged.insert(key.clone(), value.clone());
                    }
                }
                config = Value::Object(merged);
                body.insert("default".to_owned(), Value::Bool(as_default_now && !later));
            } else {
                body.insert("name".to_owned(), Value::String(unique));
                body.insert("default".to_owned(), Value::Bool(as_default_now && !later));
            }
            body.insert("config".to_owned(), config);
            body.insert(
                "key".to_owned(),
                if value_of(&key).trim().is_empty() {
                    Value::Null
                } else {
                    Value::String(value_of(&key).trim().to_owned())
                },
            );
            let Ok(result) = api_await(
                &transport,
                "/api/workbench/connection",
                Some(Value::Object(body)),
            )
            .await
            else {
                return;
            };
            let _ = call0(&transport, "loadOverview");
            let _ = call0(&transport, "drawModel");
            let inner = page.borrow_mut();
            inner.view.borrow_mut().adding = None;
            inner.view.borrow_mut().open =
                result.get("id").and_then(Value::as_str).map(str::to_owned);
            inner.view.borrow_mut().pending_default = if later {
                result.get("id").and_then(Value::as_str).map(str::to_owned)
            } else {
                None
            };
            drop(inner);
            ModelsInner::reload(&page);
            let _ = call1(
                &transport,
                "toast",
                &JsValue::from_str(&tr(chinese, "Connection added", "连接已添加")),
            );
        });
    });
    let sign_in = preset_id == "copilot" || preset_id == "chatgpt";
    let page_clone = page.clone();
    let action = if sign_in {
        let ready = items.iter().any(|profile| {
            let config = profile.get("config").cloned().unwrap_or(Value::Null);
            (preset_id == "copilot" && str_of(&config, "provider") == "copilot"
                || preset_id == "chatgpt"
                    && (str_of(&config, "auth") == "chatgpt"
                        || connection_service(&data, profile)
                            .map(|service| str_of(service, "id") == "chatgpt")
                            .unwrap_or(false)))
                && profile
                    .get("credential")
                    .and_then(|credential| credential.get("ready"))
                    .and_then(Value::as_bool)
                    == Some(true)
        });
        let label = if ready {
            tr(chinese, "Add", "添加")
        } else if preset_id == "copilot" {
            tr(chinese, "Sign in with GitHub", "使用 GitHub 登录")
        } else {
            tr(chinese, "Sign in with ChatGPT", "使用 ChatGPT 登录")
        };
        let button = button(&document, &label, "btn ink");
        let create = create.clone();
        let preset_sign = preset_id.clone();
        let create_for_signin = create.clone();
        once_click(&button, move || {
            if ready {
                let _ = create
                    .dyn_ref::<web_sys::HtmlElement>()
                    .map(|node| node.click());
            } else {
                let click = create_for_signin.clone();
                sign_in_flow(&page_clone, &preset_sign, move || {
                    let _ = click
                        .dyn_ref::<web_sys::HtmlElement>()
                        .map(|node| node.click());
                });
            }
        });
        let note = if preset_id == "copilot" {
            tr(
                chinese,
                "Authorize with a GitHub device code. Requires freehand-ai[copilot].",
                "通过 GitHub 设备码授权。需要安装 freehand-ai[copilot]。",
            )
        } else {
            tr(
                chinese,
                "Opens ChatGPT in your browser to sign in.",
                "将在浏览器中打开 ChatGPT 登录。",
            )
        };
        actions(&document, &note, &[button])
    } else {
        actions(&document, "", &[create])
    };
    let _ = host.append_child(&action);
}

fn save_connection_field(
    page: &Rc<RefCell<ModelsInner>>,
    profile: &Value,
    change: Value,
    key: Option<String>,
) {
    let weak = Rc::downgrade(page);
    let profile = profile.clone();
    spawn_local(async move {
        let Some(page) = weak.upgrade() else { return };
        let (transport, session) = {
            let inner = page.borrow();
            (inner.transport.clone(), inner.session.clone())
        };
        let mut config = profile
            .get("config")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(change) = change.as_object() {
            for (name, value) in change {
                config.insert(name.clone(), value.clone());
            }
        }
        let mut body = serde_json::Map::new();
        if let Some(session) = session {
            body.insert("session".to_owned(), Value::String(session));
        }
        body.insert(
            "id".to_owned(),
            profile.get("id").cloned().unwrap_or(Value::Null),
        );
        body.insert(
            "name".to_owned(),
            profile.get("name").cloned().unwrap_or(Value::Null),
        );
        body.insert("config".to_owned(), Value::Object(config));
        body.insert(
            "key".to_owned(),
            key.map(Value::String).unwrap_or(Value::Null),
        );
        let _ = api_await(
            &transport,
            "/api/workbench/connection",
            Some(Value::Object(body)),
        )
        .await;
        let _ = call0(&transport, "loadOverview");
        let _ = call0(&transport, "drawModel");
        ModelsInner::reload(&page);
    });
}

fn start_check(page: &Rc<RefCell<ModelsInner>>, id: String) {
    {
        let inner = page.borrow();
        if inner
            .checks
            .get(&id)
            .map(|check| check.pending)
            .unwrap_or(false)
        {
            return;
        }
    }
    page.borrow_mut().checks.insert(
        id.clone(),
        ConnectionCheck {
            pending: true,
            ..Default::default()
        },
    );
    let weak = Rc::downgrade(page);
    spawn_local(async move {
        let Some(page) = weak.upgrade() else { return };
        let (transport, session, chinese) = {
            let inner = page.borrow();
            (
                inner.transport.clone(),
                inner.session.clone(),
                inner.chinese,
            )
        };
        let mut body = serde_json::Map::new();
        if let Some(session) = session {
            body.insert("session".to_owned(), Value::String(session));
        }
        body.insert("id".to_owned(), Value::String(id.clone()));
        let called = api(
            &transport,
            "/api/workbench/connection-models",
            Some(&Value::Object(body)),
        );
        let result = match called {
            Ok(called) => {
                let promise = called
                    .dyn_into::<js_sys::Promise>()
                    .map_err(|_| JsValue::from_str("the connection check returned no promise"));
                match promise {
                    Ok(called) => {
                        await_promise(
                            crate::workbench_dom::with_timeout(
                                called,
                                5000,
                                "Connection check timed out. Try again later.",
                            )
                            .into(),
                        )
                        .await
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        let mut check = ConnectionCheck {
            pending: false,
            ..Default::default()
        };
        match result {
            Ok(value) => {
                let json = js_sys::JSON::stringify(&value)
                    .ok()
                    .and_then(|text| text.as_string())
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .unwrap_or(Value::Null);
                check.models = json
                    .get("models")
                    .and_then(Value::as_array)
                    .map(|models| {
                        models
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                check.metadata = json.get("metadata").cloned().unwrap_or(Value::Null);
            }
            Err(error) => {
                let code = Reflect::get(&error, &JsValue::from_str("code"))
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_default();
                check.error = Some(discovery_message(&code, chinese));
            }
        }
        let Some(page) = weak.upgrade() else { return };
        page.borrow_mut().checks.insert(id, check);
        ModelsInner::draw(&page);
    });
}

fn draw_details(this: &Rc<RefCell<ModelsInner>>, profile: &Value, is_default: bool) {
    let document = match this.borrow().host.owner_document() {
        Some(document) => document,
        None => return,
    };
    let (host, transport, chinese, checks) = {
        let inner = this.borrow();
        (
            inner.host.clone(),
            inner.transport.clone(),
            inner.chinese,
            inner.checks.clone(),
        )
    };
    let id = str_of(profile, "id");
    let config = profile.get("config").cloned().unwrap_or(Value::Null);
    let credential = profile.get("credential").cloned().unwrap_or(Value::Null);
    let ready = credential
        .get("ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source = str_of(&credential, "source");
    let signs = str_of(&config, "provider") == "copilot" || str_of(&config, "auth") == "chatgpt";
    let mut rows: Vec<Element> = Vec::new();
    // Key first when it is missing.
    if str_of(&config, "auth") == "none" {
        rows.push(card(
            &document,
            &tr(chinese, "Key", "密钥"),
            &tr(
                chinese,
                "Not needed for this service.",
                "这个服务不需要密钥。",
            ),
            &[],
        ));
    } else if str_of(&config, "provider") == "copilot" {
        let row = card(
            &document,
            "GitHub Copilot",
            &if ready {
                tr(
                    chinese,
                    "Signed in with your Copilot subscription.",
                    "已用你的 Copilot 订阅登录。",
                )
            } else {
                tr(
                    chinese,
                    "Requires the optional official SDK; uses your Copilot subscription.",
                    "需要安装可选的官方 SDK；使用你的 Copilot 订阅。",
                )
            },
            &[],
        );
        if !ready {
            let sign = button(
                &document,
                &tr(chinese, "Sign in with GitHub", "使用 GitHub 登录"),
                "btn ink",
            );
            let page = this.clone();
            once_click(&sign, move || sign_in_flow(&page, "copilot", || {}));
            let _ = row.append_child(&sign);
        }
        rows.push(row);
    } else if signs {
        if ready {
            rows.push(card(
                &document,
                &tr(chinese, "ChatGPT", "ChatGPT"),
                &tr(
                    chinese,
                    "Signed in with your ChatGPT plan.",
                    "已用你的 ChatGPT 订阅登录。",
                ),
                &[],
            ));
        } else {
            let sign = button(
                &document,
                &tr(chinese, "Sign in with ChatGPT", "使用 ChatGPT 登录"),
                "btn ink",
            );
            let page = this.clone();
            once_click(&sign, move || sign_in_flow(&page, "chatgpt", || {}));
            rows.push(card(
                &document,
                &tr(chinese, "ChatGPT", "ChatGPT"),
                &tr(
                    chinese,
                    "Sign in with your ChatGPT plan to use it.",
                    "用你的 ChatGPT 订阅登录后即可使用。",
                ),
                &[sign],
            ));
        }
    } else {
        let replacing = this.borrow().view.borrow().replacing;
        let where_ = match source.as_str() {
            "environment" => Some(tr(chinese, "From your environment.", "来自环境变量。")),
            "saved" => Some(tr(chinese, "Saved on this computer.", "已保存在本机。")),
            _ => None,
        };
        if let Some(where_) = where_.clone().filter(|_| !replacing) {
            let change = button(&document, &tr(chinese, "Replace", "更换"), "btn");
            let page = this.clone();
            once_click(&change, move || {
                page.borrow_mut().view.borrow_mut().replacing = true;
                ModelsInner::draw(&page);
            });
            rows.push(card(
                &document,
                &tr(chinese, "API key", "API 密钥"),
                &where_,
                &[change],
            ));
        } else {
            let key = input_box(
                &document,
                "",
                "password",
                &tr(chinese, "Paste your API key", "粘贴 API 密钥"),
            );
            let _ = key.set_attribute("autocomplete", "new-password");
            let _ = key.set_attribute("aria-label", "API key");
            let save = button(&document, &tr(chinese, "Save key", "保存密钥"), "btn ink");
            let page = this.clone();
            let profile = profile.clone();
            let key_node = key.clone();
            once_click(&save, move || {
                if value_of(&key_node).trim().is_empty() {
                    focus(&key_node);
                    return;
                }
                save_connection_field(
                    &page,
                    &profile,
                    Value::Object(Default::default()),
                    Some(value_of(&key_node).trim().to_owned()),
                );
                toast(
                    &page.borrow().transport,
                    &tr(page.borrow().chinese, "Key saved", "密钥已保存"),
                );
            });
            let detail = where_.unwrap_or_else(|| {
                tr(
                    chinese,
                    "Paste the key from your account with this service.",
                    "粘贴你在这个服务上的账户密钥。",
                )
            });
            let row = card(
                &document,
                &tr(chinese, "API key", "API 密钥"),
                &detail,
                &[key, save],
            );
            let _ = row.class_list().add_1("key-entry");
            rows.push(row);
        }
    }
    // Model picker.
    let current_model = str_of(&config, "model");
    let listed = checks
        .get(&id)
        .map(|check| check.models.clone())
        .unwrap_or_default();
    let mut choices: Vec<(String, String)> = vec![(
        String::new(),
        if str_of(profile, "default_model").is_empty() {
            tr(chinese, "Service default", "服务默认")
        } else {
            tr(
                chinese,
                &format!(
                    "Service default ({})",
                    model_text(&transport, &str_of(profile, "default_model"))
                ),
                &format!(
                    "服务默认（{}）",
                    model_text(&transport, &str_of(profile, "default_model"))
                ),
            )
        },
    )];
    let mut names: Vec<String> = vec![current_model.clone()];
    for name in &listed {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    for name in names.iter().filter(|name| !name.is_empty()) {
        choices.push((name.clone(), model_text(&transport, name)));
    }
    choices.push((
        "\u{0}other".to_owned(),
        tr(chinese, "Other model…", "其他模型…"),
    ));
    let picker = select_box(&document, &choices, &current_model);
    let _ = picker.set_attribute("aria-label", &tr(chinese, "Model", "模型"));
    let custom = input_box(
        &document,
        &current_model,
        "text",
        &tr(chinese, "Model ID", "模型 ID"),
    );
    let _ = custom.set_attribute("aria-label", &tr(chinese, "Model ID", "模型 ID"));
    let _ = custom.set_attribute("hidden", "hidden");
    let model_card = card(
        &document,
        &tr(chinese, "Model", "模型"),
        "",
        &[picker.clone(), custom.clone()],
    );
    let detail = element(&document, "span", "");
    if let Some(what) = model_card.query_selector(".what").ok().flatten() {
        let _ = what.append_child(&detail);
    }
    let check = checks.get(&id);
    detail.set_text_content(Some(
        &if check.map(|check| check.pending).unwrap_or(false) {
            tr(
                chinese,
                "Loading the models this service offers…",
                "正在读取这个服务提供的模型…",
            )
        } else if listed.is_empty() {
            tr(
                chinese,
                "Choose Other model to type a model ID.",
                "可选“其他模型…”手动填写模型 ID。",
            )
        } else {
            tr(
                chinese,
                "Pick one, or choose Other model to type one.",
                "选择一个，或选“其他模型…”手动填写。",
            )
        },
    ));
    let page = this.clone();
    let profile_next = profile.clone();
    let picker_node = picker.clone();
    let custom_node = custom.clone();
    this.borrow_mut().listeners.event(&picker, "change", move |_| {
        let value = value_of(&picker_node);
        if value == "\u{0}other" {
            let _ = custom_node.remove_attribute("hidden");
            focus(&custom_node);
            return;
        }
        save_connection_field(
            &page,
            &profile_next,
            json!({ "model": if value.is_empty() { Value::Null } else { Value::String(value) } }),
            None,
        );
    }).ok();
    let page = this.clone();
    let profile_next = profile.clone();
    let custom_node = custom.clone();
    this.borrow_mut().listeners.event(&custom, "change", move |_| {
        let value = value_of(&custom_node).trim().to_owned();
        if value == str_of(profile_next.get("config").unwrap_or(&Value::Null), "model") {
            return;
        }
        save_connection_field(
            &page,
            &profile_next,
            json!({ "model": if value.is_empty() { Value::Null } else { Value::String(value) } }),
            None,
        );
    }).ok();
    rows.push(model_card);
    let check_row = card(
        &document,
        &tr(chinese, "Connection check", "连接检查"),
        "",
        &[],
    );
    let _ = check_row.class_list().add_1("connection-check");
    let status = element(&document, "span", "connection-check-status");
    let _ = status.set_attribute("role", "status");
    let status_text = if let Some(check) = check {
        if check.pending {
            tr(
                chinese,
                "Saved · Checking connection…",
                "已保存 · 正在检查连接…",
            )
        } else if let Some(error) = &check.error {
            error.clone()
        } else if !check.models.is_empty() {
            tr(
                chinese,
                &format!("{} models found.", check.models.len()),
                &format!("已获取 {} 个模型。", check.models.len()),
            )
        } else {
            tr(
                chinese,
                "No models listed; a model ID can still be entered manually.",
                "未返回模型，仍可手动填写模型 ID。",
            )
        }
    } else {
        tr(
            chinese,
            "Lists models using the saved address and credentials.",
            "使用已保存的地址和凭据获取模型列表。",
        )
    };
    status.set_text_content(Some(&status_text));
    if let Some(what) = check_row.query_selector(".what").ok().flatten() {
        let _ = what.append_child(&status);
    }
    let retry = button(
        &document,
        &tr(
            chinese,
            if check.is_some() {
                "Check again"
            } else {
                "Check connection"
            },
            if check.is_some() {
                "重新检查"
            } else {
                "检查连接"
            },
        ),
        "btn",
    );
    let page = this.clone();
    let id_check = id.clone();
    once_click(&retry, move || start_check(&page, id_check.clone()));
    let _ = check_row.append_child(&retry);
    rows.push(check_row);
    if ready && !checks.contains_key(&id) {
        start_check(this, id.clone());
    }
    // Effort.
    let effort_now = str_of(&config, "reasoning_effort");
    let mut efforts: Vec<(String, String, Option<String>)> = vec![
        (String::new(), tr(chinese, "Default", "默认"), None),
        ("low".to_owned(), tr(chinese, "Low", "低"), None),
        ("medium".to_owned(), tr(chinese, "Medium", "中"), None),
        ("high".to_owned(), tr(chinese, "High", "高"), None),
    ];
    if !effort_now.is_empty() && !efforts.iter().any(|(value, _, _)| *value == effort_now) {
        efforts.push((effort_now.clone(), effort_now.clone(), None));
    }
    let page = this.clone();
    let profile_next = profile.clone();
    let effort = segment(
        &transport,
        &document,
        &efforts,
        &effort_now,
        "data-effort",
        &mut this.borrow_mut().listeners,
        move |value| {
            save_connection_field(
                &page,
                &profile_next,
                json!({ "reasoning_effort": if value.is_empty() { Value::Null } else { Value::String(value) } }),
                None,
            );
        },
    );
    rows.push(card(
        &document,
        &tr(chinese, "Thinking", "思考强度"),
        &tr(
            chinese,
            "How hard the model thinks before it answers.",
            "模型回答前思考的深度。",
        ),
        &[effort],
    ));
    let links = element(&document, "div", "card conn-sub conn-links");
    let advanced = button(
        &document,
        &tr(chinese, "Advanced settings", "高级设置"),
        "btn quiet-btn",
    );
    let page = this.clone();
    let id_advanced = id.clone();
    once_click(&advanced, move || {
        page.borrow_mut().view.borrow_mut().advanced = Some(id_advanced.clone());
        ModelsInner::draw(&page);
    });
    let _ = links.append_child(&advanced);
    if !is_default {
        let delete = button(
            &document,
            &tr(chinese, "Delete connection", "删除连接"),
            "btn quiet-btn danger",
        );
        let page = this.clone();
        let profile = profile.clone();
        once_click(&delete, move || {
            let page = page.clone();
            let profile = profile.clone();
            spawn_local(async move {
                let (transport, chinese, session) = {
                    let inner = page.borrow();
                    (
                        inner.transport.clone(),
                        inner.chinese,
                        inner.session.clone(),
                    )
                };
                let said = crate::workbench_settings::confirm_delete_connection(
                    &str_of(&profile, "name"),
                    chinese,
                );
                let sure = call3(
                    &transport,
                    "confirmDialog",
                    &JsValue::from_str(&said.title),
                    &JsValue::from_str(&said.detail),
                    &JsValue::from_str(&said.action),
                );
                let Ok(sure) = sure else { return };
                if await_promise(sure)
                    .await
                    .ok()
                    .and_then(|value| value.as_bool())
                    != Some(true)
                {
                    return;
                }
                let mut body = serde_json::Map::new();
                if let Some(session) = session {
                    body.insert("session".to_owned(), Value::String(session));
                }
                body.insert("operation".to_owned(), Value::String("delete".to_owned()));
                body.insert(
                    "id".to_owned(),
                    profile.get("id").cloned().unwrap_or(Value::Null),
                );
                body.insert("confirm".to_owned(), Value::Bool(true));
                if api_await(
                    &transport,
                    "/api/workbench/connection",
                    Some(Value::Object(body)),
                )
                .await
                .is_ok()
                {
                    ModelsInner::reload(&page);
                }
            });
        });
        let _ = links.append_child(&delete);
    }
    rows.push(links);
    for row in rows {
        let _ = host.append_child(&row);
    }
}

fn sign_in_flow(this: &Rc<RefCell<ModelsInner>>, service: &str, mut then: impl FnMut() + 'static) {
    let weak = Rc::downgrade(this);
    let service = service.to_owned();
    spawn_local(async move {
        let Some(page) = weak.upgrade() else { return };
        let transport = page.borrow().transport.clone();
        let mut body = serde_json::Map::new();
        body.insert("service".to_owned(), Value::String(service.clone()));
        let Ok(mut signin) = api_await(&transport, "/api/login", Some(Value::Object(body))).await
        else {
            return;
        };
        let document = match page.borrow().host.owner_document() {
            Some(document) => document,
            None => return,
        };
        let notice = element(&document, "div", "card");
        let _ = notice.set_attribute("role", "status");
        notice.set_text_content(Some(&tr(
            page.borrow().chinese,
            "Starting sign-in…",
            "正在启动登录…",
        )));
        let host = page.borrow().host.clone();
        let _ = host.prepend_with_node_1(&notice);
        let mut opened = false;
        for _ in 0..400 {
            if !active(&host) {
                break;
            }
            if let Some(error) = signin.get("error").and_then(Value::as_str) {
                let _ = call1(&transport, "notice", &JsValue::from_str(error));
                break;
            }
            if let Some(url) = signin
                .get("url")
                .and_then(Value::as_str)
                .filter(|_| !opened)
            {
                {
                    opened = true;
                    let _ = call1(&transport, "openWindow", &JsValue::from_str(url));
                    let code = signin.get("code").and_then(Value::as_str);
                    let link = element(&document, "a", "");
                    link.set_text_content(Some(&tr(
                        page.borrow().chinese,
                        "Open sign-in page",
                        "打开登录页面",
                    )));
                    let _ = link.set_attribute("href", url);
                    let _ = link.set_attribute("target", "_blank");
                    let _ = link.set_attribute("rel", "noopener noreferrer");
                    notice.replace_children_with_node_0();
                    let _ = notice.append_child(&text_node(
                        &document,
                        "span",
                        "",
                        &match code {
                            Some(code) => tr(
                                page.borrow().chinese,
                                &format!("Enter code {code} on GitHub."),
                                &format!("在 GitHub 上输入设备码 {code}。"),
                            ),
                            None => tr(
                                page.borrow().chinese,
                                "Finish signing in in your browser.",
                                "请在浏览器中完成登录。",
                            ),
                        },
                    ));
                    let _ = notice.append_child(&link);
                }
            }
            if signin.get("done").and_then(Value::as_bool) == Some(true) {
                notice.remove();
                then();
                return;
            }
            let _ = await_promise(crate::workbench_dom::sleep_ms(1500).into()).await;
            let settings = api_await(&transport, "/api/settings", None).await;
            if let Ok(settings) = settings
                && let Some(next) = settings.get("signin")
            {
                signin = next.clone();
            }
        }
        notice.remove();
        if active(&host) {
            let _ = call1(
                &transport,
                "notice",
                &JsValue::from_str(&tr(
                    page.borrow().chinese,
                    "Sign-in timed out. Try again.",
                    "登录超时，请重试。",
                )),
            );
        }
    });
}

fn tier_choices(chinese: bool, inherited: bool, value: &str) -> Vec<(String, String)> {
    let mut choices = vec![
        (
            String::new(),
            if inherited {
                tr(chinese, "Inherit connection", "继承连接设置")
            } else {
                tr(
                    chinese,
                    "Unspecified (server default)",
                    "未指定（跟随服务端）",
                )
            },
        ),
        (
            "default".to_owned(),
            tr(chinese, "Standard (default)", "标准（default）"),
        ),
        (
            "priority".to_owned(),
            tr(chinese, "Priority (fast mode)", "优先（priority）"),
        ),
        (
            "auto".to_owned(),
            tr(chinese, "Automatic (auto)", "自动（auto）"),
        ),
        ("flex".to_owned(), "Flex (flex)".to_owned()),
        ("fast".to_owned(), "Fast (fast)".to_owned()),
        ("ultrafast".to_owned(), "Ultrafast (ultrafast)".to_owned()),
        ("scale".to_owned(), "Scale (scale)".to_owned()),
    ];
    if !value.is_empty() && !choices.iter().any(|(key, _)| key == value) {
        choices.push((value.to_owned(), value.to_owned()));
    }
    choices
}

fn toggle_tiers(host: &Element, provider: &str) {
    let Ok(rows) = host.query_selector_all("[data-tier-row]") else {
        return;
    };
    for index in 0..rows.length() {
        if let Some(row) = rows
            .item(index)
            .and_then(|row| row.dyn_into::<Element>().ok())
        {
            if provider == "openai-responses" {
                let _ = row.remove_attribute("hidden");
            } else {
                let _ = row.set_attribute("hidden", "hidden");
            }
        }
    }
}

fn refresh_limits(this: &Rc<RefCell<ModelsInner>>) {
    let weak = Rc::downgrade(this);
    spawn_local(async move {
        let Some(page) = weak.upgrade() else { return };
        let (host, transport, chinese, model, cached, removed, revision) = {
            let inner = page.borrow();
            let host = inner.host.clone();
            let model = host
                .query_selector("[data-model-input]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                .to_owned();
            (
                host,
                inner.transport.clone(),
                inner.chinese,
                model,
                inner.limit_metadata.clone(),
                inner.removed_model_limits.clone(),
                inner.limits_revision,
            )
        };
        if model.is_empty() {
            let inner = page.borrow();
            if let Some(note) = inner
                .host
                .query_selector(".model-limit-note")
                .ok()
                .flatten()
            {
                note.set_text_content(Some(&tr(
                    chinese,
                    "Choose or type a model ID to fill limits from the local catalog. No network lookup is needed.",
                    "选择或输入模型 ID，即可从本地目录填入限额，无需联网查询。",
                )));
            }
            return;
        }
        let info = if let Some(info) = cached.get(&model) {
            Ok(info.clone())
        } else {
            let path = format!(
                "/api/workbench/model-metadata?{}",
                query(&[("model", Some(model.clone()))])
            );
            api_await(&transport, &path, None)
                .await
                .map(|data| data.get("metadata").cloned().unwrap_or(Value::Null))
        };
        let failed = info.is_err();
        let info = info.unwrap_or(Value::Null);
        let Some(page) = weak.upgrade() else { return };
        {
            let mut inner = page.borrow_mut();
            if inner.limits_revision != revision {
                return;
            }
            let current = inner
                .host
                .query_selector("[data-model-input]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                .to_owned();
            if current != model {
                return;
            }
            inner.limit_metadata.insert(model.clone(), info.clone());
        }
        let inner = page.borrow();
        let Ok(rows) = host.query_selector_all(".connection-model-row") else {
            return;
        };
        let mut saved: serde_json::Map<String, Value> = serde_json::Map::new();
        for index in 0..rows.length() {
            let Some(row) = rows
                .item(index)
                .and_then(|row| row.dyn_into::<Element>().ok())
            else {
                continue;
            };
            if row
                .query_selector("[data-model-id]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                != model
            {
                continue;
            }
            for name in ["context_window", "max_output_tokens"] {
                if let Some(input) = row
                    .query_selector(&format!("[data-override='{name}']"))
                    .ok()
                    .flatten()
                {
                    saved.insert(name.to_owned(), Value::String(value_of(&input)));
                }
            }
        }
        let mut filled = false;
        for name in ["context_window", "max_output_tokens"] {
            if inner.manual_limits.contains(name) {
                continue;
            }
            let Some(field) = host
                .query_selector(&format!("[data-limit='{name}']"))
                .ok()
                .flatten()
            else {
                continue;
            };
            let suggested = saved
                .get(name)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    if removed.contains(&model) {
                        None
                    } else {
                        info.get(name)
                            .and_then(Value::as_u64)
                            .map(|value| value.to_string())
                    }
                });
            let value = suggested.clone().unwrap_or_default();
            set_value(&field, &value);
            if value.is_empty() {
                let _ = field.remove_attribute("data-catalog");
                let _ = field.remove_attribute("data-scoped");
            } else {
                let _ = field.set_attribute("data-catalog", "true");
                let _ = field.set_attribute("data-scoped", "true");
                filled = true;
            }
        }
        let note = {
            let has_saved = !saved.is_empty();
            if filled {
                tr(
                    chinese,
                    "Model limits filled in · Saved for this model only. Your entries are kept; service limits may differ.",
                    "已自动填入模型限额 · 自动值仅为此模型保存，保留手动填写值；服务实际限额可能不同。",
                )
            } else if has_saved && inner.manual_limits.is_empty() {
                tr(
                    chinese,
                    "This model inherits connection defaults. Empty output uses the runtime default.",
                    "此模型沿用连接默认限额，输出上限留空时使用运行时默认值。",
                )
            } else if inner
                .limit_metadata
                .get(&model)
                .map(|info| {
                    info.get("context_window").is_some() || info.get("max_output_tokens").is_some()
                })
                .unwrap_or(false)
            {
                tr(
                    chinese,
                    "Your manual limits are kept. You can also set limits for individual models below.",
                    "已保留手动限额，也可在下方为单个模型设置限额。",
                )
            } else if failed {
                tr(
                    chinese,
                    "Could not read the local catalog. You can still enter limits manually.",
                    "暂时无法读取本地目录，仍可手动填写限额。",
                )
            } else {
                tr(
                    chinese,
                    "No limits in the local catalog. Enter your service's limits, or leave empty for defaults.",
                    "本地目录暂无此模型的限额。可按服务说明填写，或留空使用默认值。",
                )
            }
        };
        if let Some(note_node) = host.query_selector(".model-limit-note").ok().flatten() {
            note_node.set_text_content(Some(&note));
        }
    });
}

fn add_override_row(
    page: &Rc<RefCell<ModelsInner>>,
    container: &Element,
    add_button: &Element,
    id: &str,
    values: &Value,
    chinese: bool,
) {
    let Some(document) = container.owner_document() else {
        return;
    };
    let row = element(&document, "div", "connection-model-row");
    let id_field = field(&document, &tr(chinese, "Model ID", "模型 ID"), id, "text");
    let _ = id_field.1.set_attribute("data-model-id", "");
    let _ = id_field.1.set_attribute("aria-label", "Override model ID");
    for (key, title, kind) in [
        (
            "reasoning_effort",
            tr(chinese, "Reasoning effort", "推理强度"),
            "text",
        ),
        (
            "context_window",
            tr(chinese, "Context window", "上下文窗口"),
            "number",
        ),
        (
            "max_output_tokens",
            tr(chinese, "Output token limit", "输出 Token 上限"),
            "number",
        ),
    ] {
        let value = values
            .get(key)
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .filter(|value| value != "null")
            .unwrap_or_default();
        let f = field(&document, &title, &value, kind);
        let _ = f.1.set_attribute("data-override", key);
        let _ = f.1.set_attribute("aria-label", &format!("Override {key}"));
        let page_for_input = page.clone();
        let row_for_input = row.clone();
        let key_name = key.to_owned();
        let input = f.1.clone();
        let _ = page.borrow_mut().listeners.event(&f.1, "input", move |_| {
            let host = page_for_input.borrow().host.clone();
            let selected = host
                .query_selector("[data-model-input]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let own = row_for_input
                .query_selector("[data-model-id]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                .to_owned();
            if selected != own {
                return;
            }
            let scoped = host
                .query_selector(&format!("[data-limit='{key_name}']"))
                .ok()
                .flatten()
                .map(|node| node.has_attribute("data-scoped"))
                .unwrap_or(false);
            if !scoped {
                return;
            }
            if let Some(field) = host
                .query_selector(&format!("[data-limit='{key_name}']"))
                .ok()
                .flatten()
            {
                set_value(&field, &value_of(&input));
                let _ = field.remove_attribute("data-catalog");
            }
            page_for_input.borrow_mut().manual_limits.remove(&key_name);
        });
        let _ = row.append_child(&f.0);
    }
    let tier = select_box(
        &document,
        &tier_choices(chinese, true, &str_of(values, "service_tier")),
        &str_of(values, "service_tier"),
    );
    let _ = tier.set_attribute("data-override", "service_tier");
    let _ = tier.set_attribute("aria-label", "Override service_tier");
    let tier_row = element(&document, "label", "wb-field");
    let _ = tier_row.set_attribute("data-tier-row", "");
    let _ = tier_row.append_child(&text_node(
        &document,
        "span",
        "",
        &tr(chinese, "Processing tier", "处理档位"),
    ));
    let _ = tier_row.append_child(&tier);
    let _ = row.append_child(&tier_row);
    let extra = field(
        &document,
        &tr(
            chinese,
            "Extra parameters (Chat only, JSON)",
            "额外参数（仅 Chat，JSON）",
        ),
        &values
            .get("request_extra")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default(),
        "textarea",
    );
    let _ = extra.1.set_attribute("data-override", "request_extra");
    let _ = extra
        .1
        .set_attribute("aria-label", "Override request_extra");
    let _ = row.append_child(&extra.0);
    let remove = button(
        &document,
        &tr(chinese, "Remove model override", "移除模型覆盖"),
        "btn",
    );
    {
        let page = page.clone();
        let row = row.clone();
        let id_input = id_field.1.clone();
        once_click(&remove, move || {
            let removed = value_of(&id_input).trim().to_owned();
            if !removed.is_empty() {
                page.borrow_mut().removed_model_limits.insert(removed);
            }
            row.remove();
            refresh_limits(&page);
        });
    }
    let _ = row.append_child(&remove);
    let _ = row.prepend_with_node_1(&id_field.0);
    if let Some(parent) = add_button.parent_element() {
        let _ = parent.insert_before(&row, Some(add_button));
    }
    let _ = container;
}

fn connection_signature(
    provider: &Element,
    auth: &Element,
    endpoint: &Element,
    env: &Element,
    gateway: &Element,
    key: &Element,
) -> String {
    serde_json::json!([
        value_of(provider),
        value_of(auth),
        value_of(endpoint),
        value_of(env),
        value_of(gateway),
        value_of(key),
    ])
    .to_string()
}

fn draw_connection_editor(this: &Rc<RefCell<ModelsInner>>, id: &str) {
    let document = match this.borrow().host.owner_document() {
        Some(document) => document,
        None => return,
    };
    let (host, transport, chinese, data, advanced) = {
        let inner = this.borrow();
        (
            inner.host.clone(),
            inner.transport.clone(),
            inner.chinese,
            inner.data.clone(),
            inner.advanced.clone(),
        )
    };
    let Some(profile) = data
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|profile| str_of(profile, "id") == id))
        .cloned()
    else {
        this.borrow_mut().view.borrow_mut().advanced = None;
        ModelsInner::draw(this);
        return;
    };
    host.replace_children_with_node_0();
    let back = button(
        &document,
        &tr(chinese, "Back to Models", "返回模型"),
        "btn quiet-btn back-link",
    );
    if let Some(icon) = icon(&transport, "back") {
        let _ = back.prepend_with_node_1(&icon);
    }
    let page = this.clone();
    once_click(&back, move || {
        page.borrow_mut().view.borrow_mut().advanced = None;
        ModelsInner::draw(&page);
    });
    let _ = host.append_child(&back);
    let inner_host = element(&document, "div", "workbench");
    let _ = inner_host.set_attribute("data-section", "models");
    let _ = host.append_child(&inner_host);
    let config = profile.get("config").cloned().unwrap_or(Value::Null);
    {
        let mut inner = this.borrow_mut();
        inner.removed_model_limits.clear();
        inner.limit_metadata.clear();
        inner.manual_limits.clear();
        inner.scoped_limits.clear();
        inner.automatic_limits.clear();
        inner.limits_revision = 0;
        for name in ["context_window", "max_output_tokens"] {
            if config.get(name).is_some_and(|value| !value.is_null()) {
                inner.manual_limits.insert(name.to_owned());
            }
        }
    }
    let heading_node = heading(
        &document,
        &tr(
            chinese,
            &format!("Edit {}", str_of(&profile, "name")),
            &format!("编辑 {}", str_of(&profile, "name")),
        ),
        &[],
    );
    let _ = inner_host.append_child(&heading_node);
    let name = input_box(
        &document,
        &str_of(&profile, "name"),
        "text",
        &tr(chinese, "e.g. Work gateway", "例如：工作网关"),
    );
    let _ = name.set_attribute("aria-label", "Connection name");
    let _ = inner_host.append_child(&card(
        &document,
        &tr(chinese, "Name", "名称"),
        "",
        std::slice::from_ref(&name),
    ));
    let providers: Vec<String> = advanced
        .get("providers")
        .and_then(Value::as_array)
        .map(|providers| {
            providers
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                "openai-responses".to_owned(),
                "openai-chat".to_owned(),
                "anthropic".to_owned(),
            ]
        });
    let protocols = |provider: &str| match provider {
        "openai-responses" => "OpenAI Responses".to_owned(),
        "openai-chat" => "OpenAI Chat Completions".to_owned(),
        "anthropic" => "Anthropic Messages".to_owned(),
        "copilot" => "GitHub Copilot (official SDK)".to_owned(),
        other => other.to_owned(),
    };
    let provider_choices: Vec<(String, String)> = providers
        .iter()
        .map(|provider| (provider.clone(), protocols(provider)))
        .collect();
    let provider = str_of(&config, "provider");
    let provider = if provider.is_empty() {
        "openai-responses".to_owned()
    } else {
        provider
    };
    let provider_select = select_box(&document, &provider_choices, &provider);
    let _ = provider_select.set_attribute("aria-label", "Protocol");
    let _ = inner_host.append_child(&card(
        &document,
        &tr(chinese, "Protocol", "协议"),
        &tr(
            chinese,
            "How Freehand talks to the service",
            "Freehand 与服务通信的方式",
        ),
        std::slice::from_ref(&provider_select),
    ));
    let entry = |key: &str, title: &str, detail: &str, kind: &str, placeholder: &str| {
        let value = config
            .get(key)
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let node = input_box(&document, &value, kind, placeholder);
        let _ = node.set_attribute("aria-label", title);
        (
            card(&document, title, detail, std::slice::from_ref(&node)),
            node,
        )
    };
    let (endpoint_row, endpoint) = entry(
        "api_base",
        &tr(chinese, "Endpoint", "接口地址"),
        &tr(
            chinese,
            "Empty: the service's own. OpenAI APIs usually include /v1.",
            "留空使用服务默认地址。OpenAI 兼容接口通常需要包含 /v1。",
        ),
        "text",
        "https://…",
    );
    let _ = inner_host.append_child(&endpoint_row);
    let auth_choices = vec![
        ("auto".to_owned(), tr(chinese, "Automatic", "自动")),
        ("api_key".to_owned(), tr(chinese, "API key", "API 密钥")),
        (
            "chatgpt".to_owned(),
            tr(chinese, "ChatGPT sign-in", "ChatGPT 登录"),
        ),
        (
            "none".to_owned(),
            tr(chinese, "No authentication", "无需认证"),
        ),
    ];
    let auth = str_of(&config, "auth");
    let auth = if auth.is_empty() {
        "auto".to_owned()
    } else {
        auth
    };
    let auth_select = select_box(&document, &auth_choices, &auth);
    let _ = auth_select.set_attribute("aria-label", "Authentication");
    let _ = inner_host.append_child(&card(
        &document,
        &tr(chinese, "Authentication", "认证方式"),
        &tr(chinese, "Automatic prefers ChatGPT on OpenAI's own endpoint. Use API key for compatible services, or no authentication for a local server.", "自动模式在 OpenAI 官方接口优先使用 ChatGPT 登录；兼容服务选择 API 密钥，本地服务可选择无需认证。"),
        std::slice::from_ref(&auth_select),
    ));
    let (env_row, env) = entry(
        "api_key_env",
        &tr(chinese, "Key variable", "密钥变量"),
        &tr(
            chinese,
            "Environment first, then saved credentials. Use a separate variable for a custom service to avoid reusing another service's key.",
            "优先读取环境变量，其次读取已保存的凭据。自定义服务请使用独立变量名，避免误用其他服务的密钥。",
        ),
        "text",
        "CUSTOM_API_KEY",
    );
    let _ = inner_host.append_child(&env_row);
    let ready = profile
        .get("credential")
        .and_then(|credential| credential.get("ready"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let key = input_box(
        &document,
        "",
        "password",
        &if ready {
            tr(
                chinese,
                "Leave empty to keep the saved key",
                "留空保留已保存的密钥",
            )
        } else {
            tr(chinese, "Paste your API key", "粘贴 API 密钥")
        },
    );
    let _ = key.set_attribute("autocomplete", "new-password");
    let _ = key.set_attribute("aria-label", "API key");
    let source = str_of(
        &profile.get("credential").cloned().unwrap_or(Value::Null),
        "source",
    );
    let key_state = match source.as_str() {
        "environment" => tr(chinese, "From the environment variable", "来自环境变量"),
        "saved" => tr(
            chinese,
            "Saved on this computer. Paste a new one to replace it.",
            "已保存在本机。粘贴新密钥即可替换。",
        ),
        _ => tr(
            chinese,
            "Needed before this connection can be used.",
            "设置后才能使用这个连接。",
        ),
    };
    let _ = inner_host.append_child(&card(
        &document,
        &tr(chinese, "API key", "API 密钥"),
        &key_state,
        std::slice::from_ref(&key),
    ));
    let (model_row, model) = entry(
        "model",
        &tr(chinese, "Model", "模型"),
        &tr(
            chinese,
            "Any model ID the service offers; empty uses its default.",
            "服务支持的任意模型 ID；留空使用服务默认值。",
        ),
        "text",
        advanced
            .get("defaults")
            .and_then(|defaults| defaults.get("models"))
            .and_then(|models| models.get(&provider))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let _ = model.set_attribute("data-model-input", "");
    let browse = button(
        &document,
        &tr(chinese, "Load models", "加载模型列表"),
        "btn link-btn load-models",
    );
    if let Some(what) = model_row.query_selector(".what").ok().flatten() {
        let _ = what.append_child(&browse);
    }
    let available_select = select_box(
        &document,
        &[(String::new(), tr(chinese, "Choose a model…", "选择模型…"))],
        "",
    );
    let _ = available_select.set_attribute("aria-label", "Available models");
    let available_card = card(
        &document,
        &tr(chinese, "Available models", "可用模型"),
        &tr(
            chinese,
            "From this saved connection. You can also type a custom ID below.",
            "来自当前编辑的已保存连接，也可以在下方填写自定义 ID。",
        ),
        std::slice::from_ref(&available_select),
    );
    let _ = available_card.set_attribute("hidden", "hidden");
    let _ = inner_host.append_child(&model_row);
    let _ = inner_host.append_child(&available_card);
    let (effort_row, effort) = entry(
        "reasoning_effort",
        &tr(chinese, "Reasoning effort", "推理强度"),
        &tr(
            chinese,
            "A level your model supports, such as low, medium or high.",
            "填写模型支持的级别，例如 low、medium 或 high。",
        ),
        "text",
        "",
    );
    let _ = inner_host.append_child(&effort_row);
    let tier = select_box(
        &document,
        &tier_choices(chinese, false, &str_of(&config, "service_tier")),
        &str_of(&config, "service_tier"),
    );
    let _ = tier.set_attribute("aria-label", &tr(chinese, "Processing tier", "处理档位"));
    let tier_card = card(
        &document,
        &tr(chinese, "Processing tier", "处理档位"),
        &tr(
            chinese,
            "Unspecified sends no tier. Model and effort stay unchanged. Availability and pricing depend on the service; Priority/Fast can cost more. ChatGPT plan support is not confirmed. Applies to new conversations only.",
            "未指定时不发送档位，不改变模型和推理强度。支持情况和计费由服务决定，优先处理可能费用更高；ChatGPT 订阅支持情况尚未确认。保存后仅影响新会话。",
        ),
        std::slice::from_ref(&tier),
    );
    let _ = tier_card.set_attribute("data-tier-row", "");
    let _ = inner_host.append_child(&tier_card);
    let (context_row, context) = entry(
        "context_window",
        &tr(chinese, "Context window", "上下文窗口"),
        &tr(
            chinese,
            "Tokens available for context. Your entry overrides the connection's catalog defaults.",
            "上下文可用 Token 数；手动填写可覆盖目录建议值。",
        ),
        "number",
        "",
    );
    let _ = inner_host.append_child(&context_row);
    let (output_row, output) = entry(
        "max_output_tokens",
        &tr(chinese, "Output token limit", "输出 Token 上限"),
        &tr(
            chinese,
            "Maximum tokens per reply. ChatGPT sign-in ignores this setting.",
            "每次回复的 Token 上限；ChatGPT 登录模式不使用此项。",
        ),
        "number",
        "",
    );
    let _ = inner_host.append_child(&output_row);
    let _ = context.set_attribute("data-limit", "context_window");
    let _ = output.set_attribute("data-limit", "max_output_tokens");
    let limit_note = text_node(&document, "p", "model-limit-note", "");
    let _ = limit_note.set_attribute("role", "status");
    let _ = inner_host.append_child(&limit_note);
    let (gateway_wrap, gateway) = field(
        &document,
        &tr(chinese, "Gateway (JSON)", "网关（JSON）"),
        &config
            .get("gateway")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default(),
        "textarea",
    );
    let _ = inner_host.append_child(&gateway_wrap);
    let (extra_wrap, extra) = field(
        &document,
        &tr(
            chinese,
            "Extra request parameters (JSON)",
            "额外请求参数（JSON）",
        ),
        &config
            .get("request_extra")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default(),
        "textarea",
    );
    let _ = inner_host.append_child(&extra_wrap);
    let model_options = element(&document, "div", "model-overrides");
    let _ = model_options.append_child(&text_node(
        &document,
        "h4",
        "",
        &tr(chinese, "Per-model overrides", "单模型覆盖"),
    ));
    let _ = model_options.append_child(&text_node(
        &document,
        "p",
        "lede",
        &tr(
            chinese,
            "Settings for one model ID of this connection. Empty fields use the connection's own.",
            "按完整模型 ID 单独设置；留空沿用连接的设置。",
        ),
    ));
    let add_override = element(&document, "div", "override-add");
    let add_override_button = button(
        &document,
        &tr(chinese, "Add model override", "添加模型覆盖"),
        "btn",
    );
    let _ = add_override.append_child(&add_override_button);
    let _ = model_options.append_child(&add_override);
    if let Some(options) = config.get("model_options").and_then(Value::as_object) {
        for (model_id, values) in options {
            add_override_row(
                this,
                &model_options,
                &add_override_button,
                model_id,
                values,
                chinese,
            );
        }
    }
    {
        let page = this.clone();
        let container = model_options.clone();
        let add_button = add_override_button.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .click(&add_override_button, move || {
                let chinese = page.borrow().chinese;
                add_override_row(&page, &container, &add_button, "", &Value::Null, chinese);
                let host = page.borrow().host.clone();
                let provider = host
                    .query_selector("[aria-label='Protocol']")
                    .ok()
                    .flatten()
                    .map(|node| value_of(&node))
                    .unwrap_or_default();
                toggle_tiers(&host, &provider);
            });
    }
    let overrides_disclosure = disclosure(
        &transport,
        &document,
        &tr(chinese, "Per-model overrides", "单模型覆盖"),
        &[model_options],
    );
    let _ = inner_host.append_child(&overrides_disclosure);
    {
        let page = this.clone();
        let provider_node = provider_select.clone();
        let host = inner_host.clone();
        let available = available_card.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .event(&provider_select, "change", move |_| {
                let value = value_of(&provider_node);
                toggle_tiers(&host, &value);
                let _ = available.set_attribute("hidden", "hidden");
                let _ = page;
            });
        for (node, event) in [
            (&provider_select, "change"),
            (&auth_select, "change"),
            (&endpoint, "input"),
            (&env, "input"),
            (&key, "input"),
        ] {
            let available = available_card.clone();
            let _ = this.borrow_mut().listeners.event(node, event, move |_| {
                let _ = available.set_attribute("hidden", "hidden");
            });
        }
        let available = available_card.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .event(&gateway, "input", move |_| {
                let _ = available.set_attribute("hidden", "hidden");
            });
    }
    {
        let page = this.clone();
        let provider_node = provider_select.clone();
        let model_node = model.clone();
        let defaults = advanced
            .get("defaults")
            .and_then(|defaults| defaults.get("models"))
            .cloned()
            .unwrap_or(Value::Null);
        let _ = this
            .borrow_mut()
            .listeners
            .event(&provider_select, "change", move |_| {
                let value = value_of(&provider_node);
                let placeholder = defaults.get(&value).and_then(Value::as_str).unwrap_or("");
                let _ = model_node.set_attribute("placeholder", placeholder);
                let _ = page;
            });
    }
    {
        let page = this.clone();
        let model_node = model.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .event(&model, "input", move |_| {
                page.borrow_mut().limits_revision += 1;
                let _ = model_node;
                refresh_limits(&page);
            });
    }
    {
        let page = this.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .event(&model, "change", move |_| {
                refresh_limits(&page);
            });
    }
    for (name, node) in [("context_window", &context), ("max_output_tokens", &output)] {
        let page = this.clone();
        let input = node.clone();
        let key = name.to_owned();
        let _ = this.borrow_mut().listeners.event(node, "input", move |_| {
            {
                let mut inner = page.borrow_mut();
                inner.manual_limits.insert(key.clone());
            }
            let field = input.clone();
            let _ = field.remove_attribute("data-catalog");
            let _ = field.remove_attribute("data-automatic");
            let host = page.borrow().host.clone();
            let selected = host
                .query_selector("[data-model-input]")
                .ok()
                .flatten()
                .map(|node| value_of(&node))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let Ok(rows) = host.query_selector_all(".connection-model-row") else {
                return;
            };
            for index in 0..rows.length() {
                let Some(row) = rows
                    .item(index)
                    .and_then(|row| row.dyn_into::<Element>().ok())
                else {
                    continue;
                };
                let own = row
                    .query_selector("[data-model-id]")
                    .ok()
                    .flatten()
                    .map(|node| value_of(&node))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                if own != selected {
                    continue;
                }
                if let Some(row_input) = row
                    .query_selector(&format!("[data-override='{key}']"))
                    .ok()
                    .flatten()
                {
                    set_value(&row_input, &value_of(&input));
                }
            }
        });
    }
    {
        let page = this.clone();
        let select = available_select.clone();
        let select_next = select.clone();
        let available = available_card.clone();
        let model_node = model.clone();
        let _ = this
            .borrow_mut()
            .listeners
            .event(&select, "change", move |_| {
                let picked = value_of(&select_next);
                if picked.is_empty() {
                    return;
                }
                set_value(&model_node, &picked);
                let _ = available;
                refresh_limits(&page);
            });
    }
    {
        let page = this.clone();
        let browse_node = browse.clone();
        let browse_for_listener = browse_node.clone();
        let model_node = model.clone();
        let select = available_select.clone();
        let available = available_card.clone();
        let provider_node = provider_select.clone();
        let auth_node = auth_select.clone();
        let endpoint_node = endpoint.clone();
        let env_node = env.clone();
        let gateway_node = gateway.clone();
        let key_node = key.clone();
        let initial = connection_signature(
            &provider_select,
            &auth_select,
            &endpoint,
            &env,
            &gateway,
            &key,
        );
        let id_owned = id.to_owned();
        let _ = this
            .borrow_mut()
            .listeners
            .click(&browse_for_listener, move || {
                let current = connection_signature(
                    &provider_node,
                    &auth_node,
                    &endpoint_node,
                    &env_node,
                    &gateway_node,
                    &key_node,
                );
                if current != initial {
                    toast(
                        &page.borrow().transport,
                        &tr(
                            page.borrow().chinese,
                            "Save connection changes before loading models.",
                            "请先保存连接配置，再加载模型列表。",
                        ),
                    );
                    return;
                }
                let page = page.clone();
                let id = id_owned.clone();
                let select = select.clone();
                let available = available.clone();
                let model_node = model_node.clone();
                let browse = browse_node.clone();
                spawn_local(async move {
                    let (transport, session, chinese, profile_id) = {
                        let inner = page.borrow();
                        (
                            inner.transport.clone(),
                            inner.session.clone(),
                            inner.chinese,
                            inner
                                .data
                                .get("items")
                                .and_then(Value::as_array)
                                .and_then(|items| {
                                    items.iter().find(|profile| str_of(profile, "id") == id)
                                })
                                .map(|profile| str_of(profile, "id"))
                                .unwrap_or_default(),
                        )
                    };
                    if profile_id.is_empty() {
                        toast(
                            &transport,
                            &tr(
                                chinese,
                                "Save this connection before loading models.",
                                "请先保存连接，再加载模型列表。",
                            ),
                        );
                        return;
                    }
                    let mut body = serde_json::Map::new();
                    if let Some(session) = session {
                        body.insert("session".to_owned(), Value::String(session));
                    }
                    body.insert("id".to_owned(), Value::String(profile_id));
                    let Ok(got) = api_await(
                        &transport,
                        "/api/workbench/connection-models",
                        Some(Value::Object(body)),
                    )
                    .await
                    else {
                        return;
                    };
                    if let Some(metadata) = got.get("metadata").and_then(Value::as_object) {
                        let mut inner = page.borrow_mut();
                        for (name, info) in metadata {
                            inner.limit_metadata.insert(name.clone(), info.clone());
                        }
                    }
                    let models: Vec<String> = got
                        .get("models")
                        .and_then(Value::as_array)
                        .map(|models| {
                            models
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let document = page.borrow().host.owner_document();
                    let Some(document) = document else { return };
                    select.replace_children_with_node_0();
                    let option = element(&document, "option", "");
                    let _ = option.set_attribute("value", "");
                    option.set_text_content(Some(&tr(chinese, "Choose a model…", "选择模型…")));
                    let _ = select.append_child(&option);
                    for name in &models {
                        let option = element(&document, "option", "");
                        let _ = option.set_attribute("value", name);
                        option.set_text_content(Some(name));
                        let _ = select.append_child(&option);
                    }
                    if models.is_empty() {
                        let _ = available.set_attribute("hidden", "hidden");
                        toast(
                            &transport,
                            &tr(
                                chinese,
                                "No models listed. You can still enter a custom ID.",
                                "服务未返回模型列表，仍可手动填写模型 ID。",
                            ),
                        );
                        return;
                    }
                    let _ = available.remove_attribute("hidden");
                    let _ = model_node;
                    let _ = browse;
                    set_value(&model_node, &value_of(&model_node));
                });
            });
    }
    toggle_tiers(&inner_host, &value_of(&provider_select));
    refresh_limits(this);
    let saved = source == "saved";
    let remove_key = Rc::new(std::cell::Cell::new(false));
    if saved {
        let remove_key_flag = remove_key.clone();
        let remove = toggle(
            &document,
            false,
            &tr(chinese, "Remove saved key", "移除已保存的密钥"),
            &mut this.borrow_mut().listeners,
            move |on| remove_key_flag.set(on),
        );
        let _ = inner_host.append_child(&card(
            &document,
            &tr(chinese, "Remove saved key", "移除已保存的密钥"),
            &tr(chinese, "Applied when saving. Shared key variables affect other connections too; environment variables stay unchanged.", "保存时生效。不会删除环境变量；使用同一密钥变量的其他连接也会受影响。"),
            &[remove],
        ));
    }
    let save = button(&document, &tr(chinese, "Save", "保存"), "btn ink");
    let delete = if id == str_of(&data, "active") {
        None
    } else {
        Some(button(
            &document,
            &tr(chinese, "Delete connection", "删除连接"),
            "btn danger quiet-btn",
        ))
    };
    let cancel = button(&document, &tr(chinese, "Cancel changes", "取消修改"), "btn");
    let mut footer_buttons = vec![cancel.clone()];
    if let Some(delete) = &delete {
        footer_buttons.push(delete.clone());
    }
    footer_buttons.push(save.clone());
    let footer = actions(&document, "", &footer_buttons);
    let _ = inner_host.append_child(&footer);
    let page = this.clone();
    once_click(&cancel, move || {
        page.borrow_mut().view.borrow_mut().advanced = None;
        ModelsInner::draw(&page);
    });
    if let Some(delete) = delete {
        let page = this.clone();
        let profile = profile.clone();
        once_click(&delete, move || {
            let page = page.clone();
            let profile = profile.clone();
            spawn_local(async move {
                let (transport, chinese, session) = {
                    let inner = page.borrow();
                    (
                        inner.transport.clone(),
                        inner.chinese,
                        inner.session.clone(),
                    )
                };
                let said = crate::workbench_settings::confirm_delete_connection(
                    &str_of(&profile, "name"),
                    chinese,
                );
                let sure = call3(
                    &transport,
                    "confirmDialog",
                    &JsValue::from_str(&said.title),
                    &JsValue::from_str(&said.detail),
                    &JsValue::from_str(&said.action),
                );
                let Ok(sure) = sure else { return };
                if await_promise(sure)
                    .await
                    .ok()
                    .and_then(|value| value.as_bool())
                    != Some(true)
                {
                    return;
                }
                let mut body = serde_json::Map::new();
                if let Some(session) = session {
                    body.insert("session".to_owned(), Value::String(session));
                }
                body.insert("operation".to_owned(), Value::String("delete".to_owned()));
                body.insert(
                    "id".to_owned(),
                    profile.get("id").cloned().unwrap_or(Value::Null),
                );
                body.insert("confirm".to_owned(), Value::Bool(true));
                if api_await(
                    &transport,
                    "/api/workbench/connection",
                    Some(Value::Object(body)),
                )
                .await
                .is_ok()
                {
                    page.borrow_mut().view.borrow_mut().advanced = None;
                    ModelsInner::reload(&page);
                }
            });
        });
    }
    let page = this.clone();
    let profile = profile.clone();
    let remove_key_flag = remove_key.clone();
    let nodes = (
        name,
        provider_select,
        endpoint,
        auth_select,
        env,
        key,
        model,
        effort,
        context,
        output,
        tier,
        gateway,
        extra,
    );
    once_click(&save, move || {
        let page = page.clone();
        let profile = profile.clone();
        let remove_key_now = remove_key_flag.get();
        let nodes = nodes.clone();
        spawn_local(async move {
            let (transport, chinese, session) = {
                let inner = page.borrow();
                (
                    inner.transport.clone(),
                    inner.chinese,
                    inner.session.clone(),
                )
            };
            let (
                name,
                provider,
                endpoint,
                auth,
                env,
                key,
                model,
                effort,
                context,
                output,
                tier,
                gateway,
                extra,
            ) = nodes;
            let mut config = profile
                .get("config")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            config.insert("provider".to_owned(), Value::String(value_of(&provider)));
            config.insert("auth".to_owned(), Value::String(value_of(&auth)));
            for (key, value) in [
                ("api_base", &endpoint),
                ("api_key_env", &env),
                ("model", &model),
                ("reasoning_effort", &effort),
            ] {
                let typed = value_of(value).trim().to_owned();
                config.insert(
                    key.to_owned(),
                    if typed.is_empty() {
                        Value::Null
                    } else {
                        Value::String(typed)
                    },
                );
            }
            for (key, value) in [("context_window", &context), ("max_output_tokens", &output)] {
                let typed = value_of(value).trim().to_owned();
                config.insert(
                    key.to_owned(),
                    if typed.is_empty() {
                        Value::Null
                    } else {
                        typed.parse::<f64>().map(Value::from).unwrap_or(Value::Null)
                    },
                );
            }
            for (key, value) in [("gateway", &gateway), ("request_extra", &extra)] {
                let typed = value_of(value).trim().to_owned();
                if typed.is_empty() {
                    config.insert(key.to_owned(), Value::Null);
                    continue;
                }
                let parsed = js_sys::JSON::parse(&typed)
                    .ok()
                    .and_then(|value| js_sys::JSON::stringify(&value).ok()?.as_string())
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok());
                let Some(parsed) = parsed else {
                    let _ = call1(
                        &transport,
                        "notice",
                        &JsValue::from_str(&tr(
                            chinese,
                            &format!("{key} must be a JSON object."),
                            &format!("{key} 必须是 JSON 对象。"),
                        )),
                    );
                    return;
                };
                if !parsed.is_object() {
                    let _ = call1(
                        &transport,
                        "notice",
                        &JsValue::from_str(&tr(
                            chinese,
                            &format!("{key} must be a JSON object."),
                            &format!("{key} 必须是 JSON 对象。"),
                        )),
                    );
                    return;
                }
                config.insert(key.to_owned(), parsed);
            }
            let provider_value = value_of(&provider);
            let tier_value = if provider_value == "openai-responses" {
                value_of(&tier).trim().to_owned()
            } else {
                String::new()
            };
            config.insert(
                "service_tier".to_owned(),
                if tier_value.is_empty() {
                    Value::Null
                } else {
                    Value::String(tier_value)
                },
            );
            let selected_model = value_of(&model).trim().to_owned();
            let mut overrides: serde_json::Map<String, Value> = serde_json::Map::new();
            {
                let inner = page.borrow();
                let Ok(rows) = inner.host.query_selector_all(".connection-model-row") else {
                    return;
                };
                for index in 0..rows.length() {
                    let Some(row) = rows
                        .item(index)
                        .and_then(|row| row.dyn_into::<Element>().ok())
                    else {
                        continue;
                    };
                    let model_id = row
                        .query_selector("[data-model-id]")
                        .ok()
                        .flatten()
                        .map(|node| value_of(&node))
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    if model_id.is_empty() {
                        let _ = call1(
                            &transport,
                            "notice",
                            &JsValue::from_str(&tr(
                                chinese,
                                "Each override needs a unique model ID.",
                                "每项覆盖需要填写不重复的模型 ID。",
                            )),
                        );
                        return;
                    }
                    if overrides.contains_key(&model_id) {
                        let _ = call1(
                            &transport,
                            "notice",
                            &JsValue::from_str(&tr(
                                chinese,
                                "Each override needs a unique model ID.",
                                "每项覆盖需要填写不重复的模型 ID。",
                            )),
                        );
                        return;
                    }
                    let mut entry = serde_json::Map::new();
                    for (name, numeric) in [
                        ("reasoning_effort", false),
                        ("context_window", true),
                        ("max_output_tokens", true),
                        ("service_tier", false),
                        ("request_extra", false),
                    ] {
                        let Some(input) = row
                            .query_selector(&format!("[data-override='{name}']"))
                            .ok()
                            .flatten()
                        else {
                            continue;
                        };
                        let typed = value_of(&input).trim().to_owned();
                        if typed.is_empty()
                            || (name == "service_tier" && provider_value != "openai-responses")
                        {
                            continue;
                        }
                        if name == "request_extra" {
                            let parsed = js_sys::JSON::parse(&typed)
                                .ok()
                                .and_then(|value| js_sys::JSON::stringify(&value).ok()?.as_string())
                                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
                            let Some(parsed) = parsed else {
                                let _ = call1(
                                    &transport,
                                    "notice",
                                    &JsValue::from_str(&tr(
                                        chinese,
                                        "Extra parameters must be valid JSON.",
                                        "额外参数必须是有效 JSON。",
                                    )),
                                );
                                return;
                            };
                            entry.insert(name.to_owned(), parsed);
                        } else if numeric {
                            entry.insert(
                                name.to_owned(),
                                typed.parse::<f64>().map(Value::from).unwrap_or(Value::Null),
                            );
                        } else {
                            entry.insert(name.to_owned(), Value::String(typed));
                        }
                    }
                    if !entry.is_empty() {
                        overrides.insert(model_id, Value::Object(entry));
                    }
                }
            }
            for (name, node) in [("context_window", &context), ("max_output_tokens", &output)] {
                let typed = value_of(node).trim().to_owned();
                let scoped =
                    node.has_attribute("data-scoped") || node.has_attribute("data-catalog");
                if !selected_model.is_empty() && scoped {
                    if !typed.is_empty() {
                        let entry = overrides
                            .entry(selected_model.clone())
                            .or_insert_with(|| Value::Object(Default::default()));
                        if let Some(object) = entry.as_object_mut() {
                            object.insert(
                                name.to_owned(),
                                typed.parse::<f64>().map(Value::from).unwrap_or(Value::Null),
                            );
                        }
                    } else if let Some(entry) = overrides
                        .get_mut(&selected_model)
                        .and_then(Value::as_object_mut)
                    {
                        entry.remove(name);
                        if entry.is_empty() {
                            overrides.remove(&selected_model);
                        }
                    }
                    config.insert(name.to_owned(), Value::Null);
                } else {
                    config.insert(
                        name.to_owned(),
                        if typed.is_empty() {
                            Value::Null
                        } else {
                            typed.parse::<f64>().map(Value::from).unwrap_or(Value::Null)
                        },
                    );
                }
            }
            config.insert(
                "model_options".to_owned(),
                if overrides.is_empty() {
                    Value::Null
                } else {
                    Value::Object(overrides)
                },
            );
            let key_text = value_of(&key).trim().to_owned();
            let key_name = config
                .get("api_key_env")
                .and_then(Value::as_str)
                .unwrap_or("OPENAI_API_KEY");
            if !key_text.is_empty() && !crate::workbench_settings::valid_key_variable(key_name) {
                let _ = call1(
                    &transport,
                    "notice",
                    &JsValue::from_str(&tr(
                        chinese,
                        "Use an uppercase key variable, such as CUSTOM_API_KEY.",
                        "请使用大写密钥变量名，例如 CUSTOM_API_KEY。",
                    )),
                );
                return;
            }
            if value_of(&auth) == "chatgpt"
                && !crate::workbench_settings::chatgpt_endpoint_ok(
                    &value_of(&provider),
                    config
                        .get("gateway")
                        .map(|value| !value.is_null())
                        .unwrap_or(false),
                    &value_of(&endpoint),
                )
            {
                let _ = call1(
                    &transport,
                    "notice",
                    &JsValue::from_str(&tr(
                        chinese,
                        "ChatGPT sign-in is only for the official OpenAI Responses endpoint.",
                        "ChatGPT 登录仅用于 OpenAI 官方 Responses 接口。",
                    )),
                );
                return;
            }
            let mut body = serde_json::Map::new();
            if let Some(session) = session {
                body.insert("session".to_owned(), Value::String(session));
            }
            body.insert(
                "id".to_owned(),
                profile.get("id").cloned().unwrap_or(Value::Null),
            );
            body.insert("name".to_owned(), Value::String(value_of(&name)));
            body.insert("config".to_owned(), Value::Object(config));
            body.insert(
                "key".to_owned(),
                if key_text.is_empty() {
                    Value::Null
                } else {
                    Value::String(key_text)
                },
            );
            body.insert("remove_key".to_owned(), Value::Bool(remove_key_now));
            if api_await(
                &transport,
                "/api/workbench/connection",
                Some(Value::Object(body)),
            )
            .await
            .is_ok()
            {
                let _ = call0(&transport, "loadOverview");
                let _ = call0(&transport, "drawModel");
                page.borrow_mut().view.borrow_mut().advanced = None;
                ModelsInner::reload(&page);
                let _ = call1(
                    &transport,
                    "toast",
                    &JsValue::from_str(&tr(chinese, "Connection saved", "连接已保存")),
                );
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn usage_week_rolls_into_the_previous_month_and_year() {
        let now = Date::new_with_year_month_day(2030, 0, 2);
        let seconds = |day| Date::new_with_year_month_day(2029, 11, day).get_time() / 1000.0;
        assert_eq!(since(&now, "week", false), seconds(26));
        assert_eq!(since(&now, "week", true), seconds(19));
        assert_eq!(since(&now, "month", true), seconds(1));
        let sessions = [json!({"updated": seconds(28), "cost": 2.5})];
        let series = usage_buckets(&sessions, "week", false, &now);
        assert_eq!(series[1].key, day_key(seconds(28)));
        assert_eq!(series[1].cost, 2.5);
        assert_eq!(series.last().unwrap().total, 2.5);
    }
}
