use rune::Icon;

pub static DOCUMENT: Icon = Icon {
    name: "pft-document",
    view: 24.0,
    body: r#"<path d="M7 3.5h6.5L18.5 8.5V19a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 19V5A1.5 1.5 0 0 1 7 3.5Z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/><path d="M13.5 3.5V8.5H18.5M8.5 12.5h7M8.5 16h5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};
pub static UPLOAD: Icon = Icon {
    name: "pft-upload",
    view: 24.0,
    body: r#"<path d="M12 15.5V4.5M8 8.5l4-4 4 4M5 15v3a1.5 1.5 0 0 0 1.5 1.5h11A1.5 1.5 0 0 0 19 18v-3" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static SETTINGS: Icon = Icon {
    name: "pft-settings",
    view: 16.0,
    body: r#"<path d="M2.5 5h6M11.5 5h2M2.5 11h2M7.5 11h6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><circle cx="9.8" cy="5" r="1.7" stroke="currentColor" stroke-width="1.3"/><circle cx="5.7" cy="11" r="1.7" stroke="currentColor" stroke-width="1.3"/>"#,
};
pub static SUN: Icon = Icon {
    name: "pft-sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="3" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.75v1.4M8 12.85v1.4M1.75 8h1.4M12.85 8h1.4M3.58 3.58l1 1M11.42 11.42l1 1M12.42 3.58l-1 1M4.58 11.42l-1 1" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};
pub static MOON: Icon = Icon {
    name: "pft-moon",
    view: 16.0,
    body: r#"<path d="M13.2 9.7A5.6 5.6 0 0 1 6.3 2.8 5.6 5.6 0 1 0 13.2 9.7Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};
pub static CHEVRON_LEFT: Icon = Icon {
    name: "pft-chevron-left",
    view: 16.0,
    body: r#"<path d="M9.75 3.75 5.5 8l4.25 4.25" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static CHEVRON_RIGHT: Icon = Icon {
    name: "pft-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.25 3.75 10.5 8l-4.25 4.25" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static PLUS: Icon = Icon {
    name: "pft-plus",
    view: 16.0,
    body: r#"<path d="M8 3.25v9.5M3.25 8h9.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};
pub static MINUS: Icon = Icon {
    name: "pft-minus",
    view: 16.0,
    body: r#"<path d="M3.25 8h9.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};
pub static FIT: Icon = Icon {
    name: "pft-fit",
    view: 16.0,
    body: r#"<path d="M6 2.75H3.5A.75.75 0 0 0 2.75 3.5V6M10 2.75h2.5a.75.75 0 0 1 .75.75V6M6 13.25H3.5a.75.75 0 0 1-.75-.75V10M10 13.25h2.5a.75.75 0 0 0 .75-.75V10" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static EXTERNAL: Icon = Icon {
    name: "pft-external",
    view: 16.0,
    body: r#"<path d="M9.25 2.75h4v4M13 3l-5.75 5.75M11.5 9.5v2.75a1 1 0 0 1-1 1H4.25a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1H7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static FOLDER: Icon = Icon {
    name: "pft-folder",
    view: 16.0,
    body: r#"<path d="M2.25 4.75a1 1 0 0 1 1-1h3.1l1.35 1.5h5.05a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-9.5a1 1 0 0 1-1-1v-6.5Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};
pub static RETRY: Icon = Icon {
    name: "pft-retry",
    view: 16.0,
    body: r#"<path d="M13 5.2A5.5 5.5 0 1 0 13.2 10M13 2.75v3h-3" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static CHECK: Icon = Icon {
    name: "pft-check",
    view: 16.0,
    body: r#"<path d="m3.5 8.25 3 3 6-6.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static CLOCK: Icon = Icon {
    name: "pft-clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.3"/><path d="M8 4.75V8l2.25 1.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static STOP: Icon = Icon {
    name: "pft-stop",
    view: 16.0,
    body: r#"<rect x="4" y="4" width="8" height="8" rx="1.2" stroke="currentColor" stroke-width="1.3"/>"#,
};
pub static INFO: Icon = Icon {
    name: "pft-info",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.3"/><path d="M8 7.25v3.25M8 5.2v.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};
pub static ERROR: Icon = Icon {
    name: "pft-error",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8.5" stroke="currentColor" stroke-width="1.5"/><path d="m9 9 6 6M15 9l-6 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};
pub static ARROW_RIGHT: Icon = Icon {
    name: "pft-arrow-right",
    view: 16.0,
    body: r#"<path d="M3 8h9.5M9 4.5 12.5 8 9 11.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
