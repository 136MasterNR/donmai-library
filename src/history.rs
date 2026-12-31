//! Back and forward through tabs, searches, folders, and opened images and posts.
use super::*;
use egui::{Key, Modifiers, PointerButton};

#[derive(Default, Clone, PartialEq)]
pub struct View { folder: Option<String>, search: String, open: Option<u64>, tab: Tab, online: String,
    /// The post open in an online tab's viewer.
    post: Option<u64> }

/// Which tab is shown; `online` in a `View` is what the Browser tabs have searched for.
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab { #[default] Library, Donmai, /// A tab of an add-on: its ID and the tab's number in it.
    Addon(&'static str, u8), Settings(crate::settings::Section) }

impl History {
    /// The Donmai search was corrected to real tags: the same place, not a new one.
    pub fn renamed(&mut self, from: &str, to: &str) {
        for v in self.past.iter_mut().chain(&mut self.future).chain(std::iter::once(&mut self.current)) {
            if v.tab == Tab::Donmai && v.online == from { v.online = to.to_string(); }
        }
    }
}

#[derive(Default)]
pub struct History {
    pub past: Vec<View>, pub future: Vec<View>, current: View, pub request: Option<bool>,
    /// The results each online tab last showed: what was searched, and the number of the search.
    results: std::collections::HashMap<Tab, (String, u64)>,
}

impl History {
    /// The tab, and its search, last shown before Settings.
    pub fn last_outside_settings(&self) -> Option<(Tab, String)> {
        self.past.iter().rev().find(|v| !matches!(v.tab, Tab::Settings(_))).map(|v| (v.tab, v.online.clone()))
    }
}

impl App {
    fn view_now(&self) -> View {
        let (tab, online) = if self.browser.on { (Tab::Donmai, self.browser.searched().to_string()) }
            else if let Some(addon) = self.addon_tab_now() { addon }
            else if self.settings { (Tab::Settings(self.settings_section), String::new()) }
            else { (Tab::Library, String::new()) };
        let post = match tab {
            Tab::Library | Tab::Settings(_) => None,
            Tab::Donmai => self.browser.opened_post(),
            Tab::Addon(id, _) => self.addon_post(id),
        };
        View { tab, online, post, folder: self.folder.clone(), search: self.search.clone(), open: self.open.as_ref().map(|i| i.id) }
    }

    /// A post can only be reopened from the results it was opened in. After a tab's new search, the places
    /// where one of its earlier posts was open are forgotten.
    fn drop_old_posts(&mut self) {
        let now = self.view_now();
        let round = match now.tab {
            Tab::Library | Tab::Settings(_) => return,
            Tab::Donmai => self.browser.round(),
            Tab::Addon(id, _) => self.addon_round(id),
        };
        let results = (now.online, round);
        let h = &mut self.history;
        if h.results.insert(now.tab, results.clone()).map_or(true, |old| old == results) { return; }
        h.past.retain(|v| v.tab != now.tab || v.post.is_none());
        h.future.retain(|v| v.tab != now.tab || v.post.is_none());
        if h.current.tab == now.tab { h.current.post = None; }
        // Taking those out can leave the same place twice in a row.
        h.past.dedup();
        h.future.dedup();
        if h.past.last() == Some(&h.current) { h.past.pop(); }
        if h.future.last() == Some(&h.current) { h.future.pop(); }
    }

    /// Forgets where we have been, keeping where we are.
    pub fn forget_history(&mut self) {
        let current = self.view_now();
        self.history = History { current, ..Default::default() };
    }

    /// Shows a remembered tab, searching again if it has moved on to something else.
    pub(crate) fn go_to_tab(&mut self, ctx: &egui::Context, tab: Tab, online: String) {
        self.settings = false;
        match tab {
            Tab::Settings(section) => { self.browser.on = false; self.leave_addon_tabs(); self.settings = true; self.settings_section = section; }
            Tab::Library => { self.browser.on = false; self.leave_addon_tabs(); }
            Tab::Donmai => {
                self.open_browser(ctx);
                if self.browser.searched() != online {
                    if online.is_empty() { self.clear_browser(ctx); } else { self.search_for(ctx, online); }
                }
            }
            Tab::Addon(id, n) => self.go_to_addon_tab(ctx, id, n, online),
        }
    }

    /// Runs at the end of each frame: follows a back/forward request, or records where we went.
    pub fn navigate(&mut self, ctx: &egui::Context) {
        let (back, forward) = ctx.input_mut(|i| (
            i.pointer.button_pressed(PointerButton::Extra1) | i.consume_key(Modifiers::ALT, Key::ArrowLeft),
            i.pointer.button_pressed(PointerButton::Extra2) | i.consume_key(Modifiers::ALT, Key::ArrowRight),
        ));
        let request = self.history.request.take().or(if back { Some(true) } else if forward { Some(false) } else { None });
        // Another tab has taken over from Settings.
        if self.browser.on || self.addon_tab_on() { self.settings = false; }
        self.drop_old_posts();
        if let Some(back) = request {
            let h = &mut self.history;
            let Some(to) = (if back { h.past.pop() } else { h.future.pop() }) else {
                // Nowhere to go back to, but an online post still closes.
                if back { self.browser.view = None; self.close_addon_views(); }
                return;
            };
            let from = std::mem::replace(&mut h.current, to.clone());
            if back { h.future.push(from) } else { h.past.push(from) }
            self.keep_edits();
            self.browser.view = None;
            self.close_addon_views();
            (self.folder, self.search, self.open) = (to.folder, to.search, None);
            self.go_to_tab(ctx, to.tab, to.online);
            self.filter();
            if let Some(i) = to.open.and_then(|id| self.items.iter().find(|i| i.id == id).cloned()) { self.show(i); }
            match (to.post, to.tab) {
                (Some(id), Tab::Donmai) => self.reopen_post(ctx, id),
                (Some(id), Tab::Addon(addon, _)) => self.reopen_addon_post(ctx, addon, id),
                _ => {}
            }
            self.history.current = self.view_now();
            // Going to another search loads it afresh.
            self.drop_old_posts();
            ctx.request_repaint();
            return;
        }
        // Do not record every keystroke.
        if self.typing && self.open.is_none() && !self.browser.on && !self.addon_tab_on() && !self.settings { return; }
        let now = self.view_now();
        let h = &mut self.history;
        if now == h.current { return; }
        let from = std::mem::replace(&mut h.current, now);
        // Closing an image or post (Back button or Esc) counts as going back, so forward reopens it.
        if (from.open.is_some() || from.post.is_some()) && h.past.last() == Some(&h.current) {
            h.past.pop();
            h.future.push(from);
        } else {
            h.past.push(from);
            h.future.clear();
        }
    }

    /// Leaving by mouse button or keyboard must not lose what was being typed.
    pub(crate) fn keep_edits(&mut self) {
        let Some(mut i) = self.open.take() else { return };
        viewer::set_tags(&mut i.meta, &self.tags_buf);
        if let Err(e) = library::open(&self.lib).and_then(|mut db| save(&self.lib, &mut db, &i)) { self.status = e.to_string(); }
        self.reload();
    }
}
