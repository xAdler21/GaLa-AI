//! Angebotsschreiben (Platzhalter, wird ersetzt).
use leptos::prelude::*;
use uuid::Uuid;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn OfferPrintPage(id: Uuid) -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Angebotsschreiben".to_string()/>
            <EmptyState icon=Ic::Printer title="In Arbeit" text=id.to_string()/>
        </div>
    }
}
