//! Kunden (Platzhalter, wird ersetzt).
use leptos::prelude::*;
use uuid::Uuid;

use crate::components::{EmptyState, Ic, PageHeader};

#[component]
pub fn CustomersPage() -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Kunden".to_string()/>
            <EmptyState icon=Ic::Users title="In Arbeit"/>
        </div>
    }
}

#[component]
pub fn CustomerPage(id: Uuid) -> impl IntoView {
    view! {
        <div class="page">
            <PageHeader title="Kunden".to_string()/>
            <EmptyState icon=Ic::Users title="In Arbeit" text=id.to_string()/>
        </div>
    }
}
