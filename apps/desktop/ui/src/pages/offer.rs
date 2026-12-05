//! Angebot (Platzhalter, wird ersetzt).
use leptos::prelude::*;
use uuid::Uuid;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn OfferPage(id: Uuid) -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Angebot".to_string()/>
            <EmptyState icon=Ic::File title="In Arbeit" text=id.to_string()/>
        </div>
    }
}
