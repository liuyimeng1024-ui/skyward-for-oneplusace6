//! The browser: a page of the web read as text.
//!
//! A recovery has no browser engine and no framework to put one on, so what
//! this shows is the page's words, its title, and the links it holds. That is
//! enough to read a release note or find the file a page points at, which is
//! what a recovery is asked to open a page for.

use super::*;

impl App {
    /// Open the address typed on the browser's own page, and go back to the
    /// page the address was typed from.
    pub(super) fn browser_go(&mut self, now: u64) -> Vec<Effect> {
        let typed = self.state.browser_url.trim().to_string();
        if typed.is_empty() {
            self.say(self.state.lang.pick(texts::web::NO_ADDRESS), now);
            return Vec::new();
        }
        let fx = self.browser_open(&typed);
        self.back(now);
        fx
    }

    /// Open the link at `at` on the page shown.
    pub(super) fn browser_link(&mut self, at: usize) -> Vec<Effect> {
        let Some(url) = self.state.browser.as_ref().and_then(|p| p.links.get(at)).map(|l| l.url.clone()) else {
            return Vec::new();
        };
        self.browser_open(&url)
    }

    /// Go back to the page before this one.
    pub(super) fn browser_back(&mut self) -> Vec<Effect> {
        let Some(url) = self.state.browser_history.pop() else { return Vec::new() };
        self.state.browser_url = url.clone();
        self.browser_ask(&url);
        Vec::new()
    }

    /// Open `url`, keeping the page shown to come back to.
    fn browser_open(&mut self, url: &str) -> Vec<Effect> {
        if let Some(showing) = &self.state.browser
            && !showing.url.is_empty()
            && showing.url != url
        {
            self.state.browser_history.push(showing.url.clone());
        }
        self.state.browser_url = url.to_string();
        vec![self.browser_ask(url)]
    }

    /// Ask for `url`, with the page saying it is on its way.
    fn browser_ask(&mut self, url: &str) -> Effect {
        self.state.browser_loading = true;
        self.state.browser_why = None;
        self.refresh();
        Effect::FetchPage(url.to_string())
    }

    /// The page came.
    pub fn browser_loaded(&mut self, page: WebPage) {
        self.state.browser_url = page.url.clone();
        self.state.browser = Some(page);
        self.state.browser_loading = false;
        self.state.browser_why = None;
        self.refresh();
    }

    /// The page did not come, and why.
    pub fn browser_failed(&mut self, why: String) {
        self.state.browser_loading = false;
        self.state.browser_why = Some(why);
        self.refresh();
    }
}
