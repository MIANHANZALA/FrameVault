//! Reusable in-app top-right toast notification manager.
//!
//! Features:
//! - Semantic levels: `Success`, `Warning`, `Error`
//! - Deduplication of identical notifications within 1.5s
//! - Non-overlapping vertical stack capped at `MAX_VISIBLE`
//! - Smooth cubic ease-out slide-in (180ms) and fade-out (220ms)
//! - Auto-dismiss after ~3.0s and manual dismissal via `dismiss(id)`
//! - Zero background timer activity when idle (`has_active() == false`)

use std::time::{Duration, Instant};

pub const MAX_VISIBLE: usize = 4;
pub const HOLD_MS: u64 = 3000;
pub const ENTER_MS: f32 = 180.0;
pub const EXIT_MS: f32 = 220.0;
pub const DEDUP_WINDOW_MS: u64 = 1500;
pub const SLIDE_DISTANCE_DIP: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub id: u64,
    pub level: ToastLevel,
    pub title: String,
    pub description: String,
    pub created_at: Instant,
    pub dismissing_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToastRenderItem {
    pub id: u64,
    pub level: ToastLevel,
    pub title: String,
    pub description: String,
    pub alpha: f32,
    pub slide_x: f32,
}

pub struct ToastManager {
    next_id: u64,
    items: Vec<ToastItem>,
}

impl Default for ToastManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastManager {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    /// Pushes a toast notification with deduplication within `DEDUP_WINDOW_MS`.
    /// Returns the toast ID (existing ID if deduplicated).
    pub fn push(
        &mut self,
        level: ToastLevel,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> u64 {
        self.push_at(level, title, description, Instant::now())
    }

    pub fn push_at(
        &mut self,
        level: ToastLevel,
        title: impl Into<String>,
        description: impl Into<String>,
        now: Instant,
    ) -> u64 {
        let title = title.into();
        let description = description.into();

        // Deduplicate identical active toast within 1.5s
        if let Some(existing) = self.items.iter_mut().find(|t| {
            t.dismissing_at.is_none()
                && t.level == level
                && t.title == title
                && t.description == description
                && now.saturating_duration_since(t.created_at)
                    < Duration::from_millis(DEDUP_WINDOW_MS)
        }) {
            existing.created_at = now;
            return existing.id;
        }

        // Enforce max visible cap by dropping the oldest entry
        while self.items.len() >= MAX_VISIBLE {
            self.items.remove(0);
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.items.push(ToastItem {
            id,
            level,
            title,
            description,
            created_at: now,
            dismissing_at: None,
        });
        id
    }

    /// Pushes an immediately fully-visible toast (used for deterministic screenshot capture).
    pub fn push_settled(
        &mut self,
        level: ToastLevel,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> u64 {
        let now = Instant::now();
        let id = self.push_at(level, title, description, now);
        if let Some(item) = self.items.iter_mut().find(|t| t.id == id) {
            item.created_at = now - Duration::from_millis(500);
        }
        id
    }

    /// Begins smooth dismissal animation for the specified toast.
    pub fn dismiss(&mut self, id: u64) {
        self.dismiss_at(id, Instant::now());
    }

    pub fn dismiss_at(&mut self, id: u64, now: Instant) {
        if let Some(item) = self.items.iter_mut().find(|t| t.id == id) {
            if item.dismissing_at.is_none() {
                item.dismissing_at = Some(now);
            }
        }
    }

    /// Removes a toast immediately (used when dismissing by UI click if desired).
    #[allow(dead_code)]
    pub fn remove_now(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
    }

    /// Advances auto-dismissal timers and prunes finished toasts.
    /// Returns `true` if any toast remains active/animating.
    pub fn tick(&mut self, now: Instant) -> bool {
        let hold_dur = Duration::from_millis(HOLD_MS);
        let exit_dur = Duration::from_millis(EXIT_MS as u64);

        for item in &mut self.items {
            if item.dismissing_at.is_none()
                && now.saturating_duration_since(item.created_at) >= hold_dur
            {
                item.dismissing_at = Some(item.created_at + hold_dur);
            }
        }

        self.items.retain(|item| match item.dismissing_at {
            Some(at) => now.saturating_duration_since(at) < exit_dur,
            None => true,
        });

        !self.items.is_empty()
    }

    pub fn has_active(&self) -> bool {
        !self.items.is_empty()
    }

    /// Returns render-ready toast snapshots ordered newest-first (top of stack).
    pub fn visible_items(&self, now: Instant) -> Vec<ToastRenderItem> {
        self.items
            .iter()
            .rev()
            .map(|item| {
                let (alpha, slide_x) = if let Some(dismiss_at) = item.dismissing_at {
                    let t = (now.saturating_duration_since(dismiss_at).as_secs_f32() * 1000.0
                        / EXIT_MS)
                        .clamp(0.0, 1.0);
                    let eased = 1.0 - t;
                    (eased, SLIDE_DISTANCE_DIP * 0.5 * t)
                } else {
                    let elapsed_ms =
                        now.saturating_duration_since(item.created_at).as_secs_f32() * 1000.0;
                    let enter_t = (elapsed_ms / ENTER_MS).clamp(0.0, 1.0);
                    // Cubic ease-out
                    let inv = 1.0 - enter_t;
                    let eased = 1.0 - inv * inv * inv;
                    (eased, SLIDE_DISTANCE_DIP * (1.0 - eased))
                };

                ToastRenderItem {
                    id: item.id,
                    level: item.level,
                    title: item.title.clone(),
                    description: item.description.clone(),
                    alpha: alpha.clamp(0.0, 1.0),
                    slide_x: slide_x.clamp(0.0, SLIDE_DISTANCE_DIP),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_identical_notifications_within_window() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        let id1 = mgr.push_at(
            ToastLevel::Success,
            "Video codec updated",
            "HEVC is now selected.",
            t0,
        );
        let id2 = mgr.push_at(
            ToastLevel::Success,
            "Video codec updated",
            "HEVC is now selected.",
            t0 + Duration::from_millis(500),
        );
        assert_eq!(id1, id2);
        assert_eq!(mgr.visible_items(t0 + Duration::from_millis(500)).len(), 1);
    }

    #[test]
    fn stacks_multiple_distinct_notifications_up_to_cap() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        for i in 0..6 {
            mgr.push_at(
                ToastLevel::Success,
                format!("Setting {i}"),
                format!("Value {i}"),
                t0 + Duration::from_millis(i * 20),
            );
        }
        let vis = mgr.visible_items(t0 + Duration::from_millis(300));
        assert_eq!(vis.len(), MAX_VISIBLE);
        assert_eq!(vis[0].title, "Setting 5");
    }

    #[test]
    fn auto_dismisses_and_supports_manual_dismiss() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        let id_a = mgr.push_at(ToastLevel::Success, "A", "First", t0);
        let _id_b = mgr.push_at(ToastLevel::Warning, "B", "Second", t0);

        mgr.dismiss_at(id_a, t0 + Duration::from_millis(100));
        assert!(mgr.tick(t0 + Duration::from_millis(100 + EXIT_MS as u64 + 10)));
        let remaining = mgr.visible_items(t0 + Duration::from_millis(400));
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].title, "B");

        // After hold + exit, queue drains completely.
        assert!(!mgr.tick(t0 + Duration::from_millis(HOLD_MS + EXIT_MS as u64 + 50)));
        assert!(!mgr.has_active());
    }

    #[test]
    fn animation_values_stay_bounded() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        mgr.push_at(ToastLevel::Error, "Save failed", "Disk full.", t0);

        let start = &mgr.visible_items(t0)[0];
        assert!(start.alpha >= 0.0 && start.alpha <= 1.0);
        assert!(start.slide_x >= 0.0 && start.slide_x <= SLIDE_DISTANCE_DIP);

        let settled = &mgr.visible_items(t0 + Duration::from_millis(500))[0];
        assert!((settled.alpha - 1.0).abs() < 0.001);
        assert!(settled.slide_x.abs() < 0.001);
    }
}
