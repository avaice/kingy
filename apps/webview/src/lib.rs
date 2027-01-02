//! HTML+CSS+JS のページを Kingy のアプリの中で動かす（ブラウザと HTML アプリの土台）
//!
//! `Screen` が並べて描き、`Live` が JS を動かす。`View` はその 2 つをまとめて、
//! 1 つのページを開く・入力を渡す・描く、までをする。
#![no_std]

extern crate alloc;

pub mod ai;
pub mod api;
pub mod audio;
pub mod connector;
pub mod cookie;
pub mod download;
pub mod field;
pub mod files;
pub mod form;
pub mod frame;
pub mod frames;
pub mod guard;
pub mod hsts;
pub mod page;
mod passkey;
mod pdf_pages;
mod pdf_view;
pub mod kit;
pub mod live;
mod memory;
mod midi_link;
pub mod modal;
pub mod select;
pub mod session;
pub mod sites;
pub mod caret;
mod clip;
mod editor;
mod find;
mod glide;
mod jobs;
pub mod net;
pub mod preview;
pub mod pulse;
pub mod reader;
pub mod script;
mod services;
mod socket;
pub mod style;
pub mod test;
pub mod styled;
pub mod swipe;
pub mod unpack;
pub mod update;
mod video_controls;
pub mod view;
pub mod websocket;
pub mod wire;
pub mod workers;
