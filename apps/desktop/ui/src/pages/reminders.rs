//! Wiedervorlagen (Platzhalter, wird ersetzt).
use leptos::prelude::*;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn RemindersPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Wiedervorlagen".to_string()/>
            <EmptyState icon=Ic::Bell title="In Arbeit"/>
        </div>
    }
}
