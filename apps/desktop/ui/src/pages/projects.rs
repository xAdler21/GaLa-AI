//! Projekte (Platzhalter, wird ersetzt).
use leptos::prelude::*;
use uuid::Uuid;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn ProjectsPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Projekte".to_string()/>
            <EmptyState icon=Ic::Folder title="In Arbeit"/>
        </div>
    }
}

#[component]
pub fn ProjectPage(id: Uuid) -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Projekte".to_string()/>
            <EmptyState icon=Ic::Folder title="In Arbeit" text=id.to_string()/>
        </div>
    }
}
