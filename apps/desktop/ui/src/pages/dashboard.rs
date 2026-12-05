//! Übersicht (Platzhalter, wird ersetzt).
use leptos::prelude::*;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn DashboardPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Übersicht".to_string()/>
            <EmptyState icon=Ic::Home title="In Arbeit"/>
        </div>
    }
}
