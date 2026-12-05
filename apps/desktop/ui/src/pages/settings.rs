//! Einstellungen (Platzhalter, wird ersetzt).
use leptos::prelude::*;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn SettingsPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Einstellungen".to_string()/>
            <EmptyState icon=Ic::Settings title="In Arbeit"/>
        </div>
    }
}
