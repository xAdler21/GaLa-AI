//! Preisauskunft (Platzhalter, wird ersetzt).
use leptos::prelude::*;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn PricesPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Preisauskunft".to_string()/>
            <EmptyState icon=Ic::Euro title="In Arbeit"/>
        </div>
    }
}
