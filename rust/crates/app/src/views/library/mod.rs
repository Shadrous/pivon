//! Docked library sections: knowledge, memory, skills and schedule.

pub mod knowledge;
pub mod memory;
pub mod schedule;
pub mod skills;

use crate::state::{AppState, Section};
use gpui::{div, AnyElement, AppContext, Context, Entity, IntoElement, Window};

#[derive(Default)]
pub struct Library {
    knowledge: Option<Entity<knowledge::KnowledgeView>>,
    memory: Option<Entity<memory::MemoryView>>,
    skills: Option<Entity<skills::SkillsView>>,
    schedule: Option<Entity<schedule::ScheduleView>>,
}

impl Library {
    pub fn ensure<T: 'static>(
        &mut self,
        section: Section,
        state: Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        match section {
            Section::Knowledge if self.knowledge.is_none() => {
                self.knowledge = Some(cx.new(|cx| knowledge::KnowledgeView::new(state, window, cx)))
            }
            Section::Memory if self.memory.is_none() => {
                self.memory = Some(cx.new(|cx| memory::MemoryView::new(state, window, cx)))
            }
            Section::Skills if self.skills.is_none() => {
                self.skills = Some(cx.new(|cx| skills::SkillsView::new(state, window, cx)))
            }
            Section::Schedule if self.schedule.is_none() => {
                self.schedule = Some(cx.new(|cx| schedule::ScheduleView::new(state, window, cx)))
            }
            _ => {}
        }
    }

    pub fn view(&self, section: Section) -> AnyElement {
        match section {
            Section::Knowledge => self.knowledge.clone().map(|v| v.into_any_element()),
            Section::Memory => self.memory.clone().map(|v| v.into_any_element()),
            Section::Skills => self.skills.clone().map(|v| v.into_any_element()),
            Section::Schedule => self.schedule.clone().map(|v| v.into_any_element()),
            Section::Chat => None,
        }
        .unwrap_or_else(|| div().into_any_element())
    }
}
