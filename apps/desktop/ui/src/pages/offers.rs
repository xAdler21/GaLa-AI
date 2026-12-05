//! Angebote (Platzhalter, wird ersetzt).
use leptos::prelude::*;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn OffersPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Angebote".to_string()/>
            <EmptyState icon=Ic::File title="In Arbeit"/>
        </div>
    }
}
