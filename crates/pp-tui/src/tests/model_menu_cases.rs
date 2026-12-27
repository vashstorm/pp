use super::*;

mod panel_cases;
mod shortcut_cases;

fn completion_states() -> impl Iterator<Item = State> {
    [
        State::ManagingMcp,
        State::ManagingPlugins,
        State::Ready,
        State::Running,
        State::RunningShell,
        State::RunningTools,
        State::RunningWebSearch,
        State::Cancelling,
        State::Compacting,
        State::InspectingContext,
        State::Resetting,
        State::SwitchingModel,
        State::SavingModelSettings,
        State::SavingThinkDefault,
        State::Resuming,
        State::ReadingTree,
        State::NavigatingTree,
        State::ListingPlans,
        State::ReadingListedPlan,
        State::OpeningListedPlan,
        State::RenamingPlan,
        State::DeletingPlan,
        State::Unavailable,
        State::ChangingPlan,
        State::ReadingPlan,
        State::PreparingExecution,
        State::ReviewingPlan,
    ]
    .into_iter()
}
