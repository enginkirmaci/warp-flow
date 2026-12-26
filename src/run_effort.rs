//! Run-level effort shifting for the New run page.
//!
//! One pure resolver turns the flow's declared step efforts and the cached
//! harness catalog into the plan the Run Setting shows and the graph Create
//! pins: every enabled harness step with an explicit effort moves the same
//! number of tiers in its own model's ladder, while unset efforts follow the
//! model default and stay untouched. Nothing here reads disk or starts a
//! harness.

use std::fmt;

use warp_flow_core::graph::{Step, StepKind, Workflow};

use crate::store::CatalogEntry;

/// The effort a run's Max effort control is at, relative to the flow's own
/// highest explicit effort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortPlan {
    /// The merged tier ladder, in ascending effort order.
    pub ladder: Vec<String>,
    /// The flow's highest explicit effort; the control starts here.
    pub default_tier: String,
    /// The tier the control is at; the flow default when the chosen tier is
    /// not on the ladder.
    pub tier: String,
    /// Tiers moved from [`Self::default_tier`]: positive raises, negative
    /// lowers.
    pub shift: i32,
    /// Every enabled harness step, in pipeline order.
    pub rows: Vec<EffortRow>,
    /// The steps the Breakdown does not list, by kind.
    pub not_listed: NotListed,
    /// The graph to pin: enabled harness steps with an explicit effort already
    /// shifted; every other field and step is unchanged.
    pub workflow: Workflow,
}

impl EffortPlan {
    /// How many of the listed harness steps this run actually changes.
    pub fn changed_rows(&self) -> usize {
        self.rows.iter().filter(|row| row.changed()).count()
    }
}

/// One enabled harness step as the Breakdown lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortRow {
    /// The step's id.
    pub step: String,
    /// Whether the step runs once per task.
    pub per_task: bool,
    /// The model the step names, when it names one.
    pub model: Option<String>,
    /// The effort the flow declares, or `None` for the model default.
    pub flow_effort: Option<String>,
    /// The effort this run will use, or `None` for the model default.
    pub run_effort: Option<String>,
    /// Clamp and gap notes, in the order the Breakdown shows them.
    pub notes: Vec<EffortNote>,
}

impl EffortRow {
    /// Whether this run changes the step's effort.
    pub fn changed(&self) -> bool {
        self.flow_effort != self.run_effort
    }
}

/// One thing the Breakdown says about a row beyond its two efforts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortNote {
    /// The step's model has no `tier`; the step used its nearest available
    /// tier in the direction of the shift.
    MissingTier {
        /// The tier the flow ladder expected at this position.
        tier: String,
    },
    /// The shift would go below the model's lowest variant; the step stayed
    /// at it.
    AtLowest,
    /// The shift would go above the model's highest variant; the step stayed
    /// at it.
    AtHighest,
}

impl EffortNote {
    /// The Breakdown's short note for this row.
    pub fn text(&self) -> String {
        match self {
            Self::MissingTier { tier } => format!("no {tier} on this model"),
            Self::AtLowest => "at lowest".to_owned(),
            Self::AtHighest => "at highest".to_owned(),
        }
    }
}

/// What the Breakdown leaves out, so its footnote can say what is not shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotListed {
    /// Gate steps, enabled or not.
    pub gates: usize,
    /// Question steps, enabled or not.
    pub questions: usize,
    /// Merge steps, enabled or not.
    pub merges: usize,
    /// Summary steps, enabled or not.
    pub summaries: usize,
    /// Cleanup steps, enabled or not.
    pub cleanups: usize,
    /// Disabled harness steps.
    pub disabled_harness: usize,
}

impl NotListed {
    /// The footnote naming every omitted kind that has a count, or `None` when
    /// every step is listed.
    pub fn footnote(&self) -> Option<String> {
        let mut parts = Vec::new();
        push_count(&mut parts, self.gates, "gate", "gates");
        push_count(&mut parts, self.questions, "question", "questions");
        push_count(&mut parts, self.merges, "merge", "merges");
        push_count(&mut parts, self.summaries, "summary", "summaries");
        push_count(&mut parts, self.cleanups, "cleanup", "cleanups");
        push_count(
            &mut parts,
            self.disabled_harness,
            "disabled harness step",
            "disabled harness steps",
        );
        if parts.is_empty() {
            return None;
        }
        let list = match parts.split_last() {
            Some((last, rest)) if !rest.is_empty() => {
                format!("{} and {last}", rest.join(", "))
            }
            _ => parts.join(", "),
        };
        Some(format!("Not listed: {list}."))
    }
}

/// Why the Run Setting cannot offer an effort shift for this flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortUnavailable {
    /// The flow has no enabled harness steps.
    NoHarnessSteps,
    /// No enabled harness step has an explicit effort.
    NoExplicitEffort,
    /// A step with an explicit effort names no model.
    MissingModel {
        /// The step that declares the effort.
        step: String,
    },
    /// The catalog has no entry for a step's model.
    UnknownModel {
        /// The step that names the model.
        step: String,
        /// The model the step names.
        model: String,
        /// The harness the step names, when it names one.
        harness: Option<String>,
    },
    /// The step's model publishes no effort variants.
    NoVariants {
        /// The step that declares the effort.
        step: String,
        /// The model with no variants.
        model: String,
    },
    /// The step's declared effort is not one of its model's variants.
    UnknownEffort {
        /// The step that declares the effort.
        step: String,
        /// The effort it declares.
        effort: String,
        /// The model whose ladder does not hold it.
        model: String,
    },
    /// The models' ladders cannot be ordered into one shared ladder.
    Unmergeable {
        /// The models (with their harness when one is named) whose ladders
        /// disagree.
        models: Vec<String>,
    },
}

impl fmt::Display for EffortUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHarnessSteps => {
                f.write_str("This flow has no enabled harness steps to set an effort for.")
            }
            Self::NoExplicitEffort => {
                f.write_str("This flow leaves every effort to the model default.")
            }
            Self::MissingModel { step } => write!(
                f,
                "Step `{step}` names an effort but no model, so its effort levels are unknown."
            ),
            Self::UnknownModel {
                step,
                model,
                harness: Some(harness),
            } => write!(
                f,
                "The catalog has no model `{model}` in harness `{harness}` for step `{step}`, so \
                 its effort levels are unknown."
            ),
            Self::UnknownModel {
                step,
                model,
                harness: None,
            } => write!(
                f,
                "The catalog has no model `{model}` for step `{step}`, so its effort levels are \
                 unknown."
            ),
            Self::NoVariants { step, model } => write!(
                f,
                "Model `{model}` publishes no effort levels, so step `{step}` cannot be adjusted."
            ),
            Self::UnknownEffort {
                step,
                effort,
                model,
            } => write!(
                f,
                "Step `{step}` names effort `{effort}`, which model `{model}` does not publish."
            ),
            Self::Unmergeable { models } => {
                let list = models
                    .iter()
                    .map(|model| format!("`{model}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    f,
                    "The effort levels of these models cannot be put in one shared order: {list}."
                )
            }
        }
    }
}

/// One explicit-effort step's own ladder, kept so the shift can run on its
/// positions.
struct StepLadder {
    /// The model key the step names, for the Breakdown and the model list.
    model: String,
    /// The model's variants in the door's ascending order.
    variants: Vec<String>,
    /// The effort the flow declares for this step.
    declared: String,
    /// Where [`Self::declared`] sits in [`Self::variants`].
    declared_index: usize,
}

/// Resolve the Run Setting for `workflow` against the cached `catalog`.
///
/// `chosen` is the tier picked in the Max effort control, or `None` to follow
/// the flow's own highest explicit effort. A tier that is not on the merged
/// ladder falls back to the flow default; the returned plan always carries the
/// tier it actually used. The shift is symmetric: a move of N tiers raises or
/// lowers every enabled harness step with an explicit effort N positions in
/// its own model's ladder, clamped at either end.
///
/// # Errors
///
/// [`EffortUnavailable`] when the flow has no explicit effort to adjust, a
/// needed model's ladder cannot be read, or the models' ladders cannot be put
/// in one shared order.
pub fn plan(
    workflow: &Workflow,
    catalog: &[CatalogEntry],
    chosen: Option<&str>,
) -> Result<EffortPlan, EffortUnavailable> {
    let mut ladders: Vec<Option<StepLadder>> = workflow.steps.iter().map(|_| None).collect();
    let mut models: Vec<String> = Vec::new();
    let mut explicit = 0usize;
    for (index, step) in workflow.steps.iter().enumerate() {
        if !step.enabled || step.kind != StepKind::Harness {
            continue;
        }
        let Some(declared) = declared_effort(step) else {
            continue;
        };
        explicit += 1;
        let Some(model) = declared_model(step) else {
            return Err(EffortUnavailable::MissingModel {
                step: step.id.clone(),
            });
        };
        let harness = declared_harness(step);
        let variants = model_variants(catalog, harness, model).ok_or_else(|| {
            EffortUnavailable::UnknownModel {
                step: step.id.clone(),
                model: model.to_owned(),
                harness: harness.map(str::to_owned),
            }
        })?;
        if variants.is_empty() {
            return Err(EffortUnavailable::NoVariants {
                step: step.id.clone(),
                model: model.to_owned(),
            });
        }
        let declared_index = variants
            .iter()
            .position(|variant| variant == declared)
            .ok_or_else(|| EffortUnavailable::UnknownEffort {
                step: step.id.clone(),
                effort: declared.to_owned(),
                model: model.to_owned(),
            })?;
        // Keep a readable model label for an unmergeable message; a harness
        // name disambiguates two harnesses that publish the same model key.
        let label = match harness {
            Some(id) => format!("{id}:{model}"),
            None => model.to_owned(),
        };
        if !models.contains(&label) {
            models.push(label);
        }
        ladders[index] = Some(StepLadder {
            model: model.to_owned(),
            variants: variants.to_vec(),
            declared: declared.to_owned(),
            declared_index,
        });
    }

    if explicit == 0 {
        let any_harness = workflow
            .steps
            .iter()
            .any(|step| step.enabled && step.kind == StepKind::Harness);
        return Err(if any_harness {
            EffortUnavailable::NoExplicitEffort
        } else {
            EffortUnavailable::NoHarnessSteps
        });
    }

    let ladder_lists: Vec<&[String]> = ladders
        .iter()
        .flatten()
        .map(|ladder| ladder.variants.as_slice())
        .collect();
    let merged = merge_ladders(&ladder_lists, &models)?;

    let default_index = ladders
        .iter()
        .flatten()
        .map(|ladder| {
            merged
                .iter()
                .position(|tier| tier == &ladder.declared)
                .expect("the merged ladder holds every declared effort")
        })
        .max()
        .expect("at least one explicit effort was collected");
    let chosen_index = chosen
        .and_then(|tier| merged.iter().position(|candidate| candidate == tier))
        .unwrap_or(default_index);
    let default_tier = merged[default_index].clone();
    let tier = merged[chosen_index].clone();
    let shift = i32::try_from(chosen_index).expect("an effort ladder fits in i32")
        - i32::try_from(default_index).expect("an effort ladder fits in i32");

    let mut shifted = workflow.clone();
    let mut rows = Vec::new();
    let mut not_listed = NotListed::default();
    for (index, step) in shifted.steps.iter_mut().enumerate() {
        if !step.enabled {
            if step.kind == StepKind::Harness {
                not_listed.disabled_harness += 1;
            } else {
                count_not_listed(&mut not_listed, step.kind);
            }
            continue;
        }
        if step.kind != StepKind::Harness {
            count_not_listed(&mut not_listed, step.kind);
            continue;
        }
        let Some(ladder) = ladders[index].as_ref() else {
            // An unset effort follows the model default; the door does not
            // publish that default, so the shift never guesses one.
            rows.push(EffortRow {
                step: step.id.clone(),
                per_task: step.per_task,
                model: declared_model(step).map(str::to_owned),
                flow_effort: None,
                run_effort: None,
                notes: Vec::new(),
            });
            continue;
        };

        let highest = i32::try_from(ladder.variants.len() - 1).expect("a ladder fits in i32");
        let declared = i32::try_from(ladder.declared_index).expect("a ladder fits in i32");
        let raw = declared + shift;
        let run_tier = ladder.variants[usize::try_from(raw.clamp(0, highest))
            .expect("a clamped ladder index is non-negative")]
        .clone();

        // The tier the flow ladder would have expected at this step's
        // position; a different run tier means this model's ladder lacks it.
        let flow_index = merged
            .iter()
            .position(|tier| tier == &ladder.declared)
            .expect("the merged ladder holds every declared effort");
        let flow_highest = i32::try_from(merged.len() - 1).expect("a ladder fits in i32");
        let expected_index = i32::try_from(flow_index).expect("a ladder fits in i32") + shift;
        let expected = merged[usize::try_from(expected_index.clamp(0, flow_highest))
            .expect("a clamped ladder index is non-negative")]
        .clone();

        let mut notes = Vec::new();
        if expected != run_tier {
            notes.push(EffortNote::MissingTier { tier: expected });
        }
        if raw < 0 {
            notes.push(EffortNote::AtLowest);
        }
        if raw > highest {
            notes.push(EffortNote::AtHighest);
        }

        step.effort = Some(run_tier.clone());
        rows.push(EffortRow {
            step: step.id.clone(),
            per_task: step.per_task,
            model: Some(ladder.model.clone()),
            flow_effort: Some(ladder.declared.clone()),
            run_effort: Some(run_tier),
            notes,
        });
    }

    Ok(EffortPlan {
        ladder: merged,
        default_tier,
        tier,
        shift,
        rows,
        not_listed,
        workflow: shifted,
    })
}

/// The effort the step declares, with an empty or blank value read as unset,
/// the same rule the engine applies.
fn declared_effort(step: &Step) -> Option<&str> {
    declared(step.effort.as_deref())
}

/// The model the step declares, with an empty or blank value read as unset.
fn declared_model(step: &Step) -> Option<&str> {
    declared(step.model.as_deref())
}

/// The harness the step declares, with an empty or blank value read as unset.
fn declared_harness(step: &Step) -> Option<&str> {
    declared(step.harness.as_deref())
}

fn declared(value: Option<&str>) -> Option<&str> {
    value.filter(|name| !name.trim().is_empty())
}

/// The variants of `model` in the harness `harness` names, or in the first
/// harness that publishes it when the step names none.
fn model_variants<'a>(
    catalog: &'a [CatalogEntry],
    harness: Option<&str>,
    model: &str,
) -> Option<&'a [String]> {
    let harness = match harness {
        Some(id) => catalog.iter().find(|entry| entry.id == id)?,
        None => catalog
            .iter()
            .find(|entry| entry.models.iter().any(|candidate| candidate.key == model))?,
    };
    harness
        .models
        .iter()
        .find(|entry| entry.key == model)
        .map(|entry| entry.variants.as_slice())
}

/// Merge the models' ladders into one ascending order.
///
/// Every adjacent pair on a ladder becomes an ordering edge. A single
/// topological order is the only one the ladders all agree on; when two tiers
/// are never ordered relative to each other (two ladders with nothing in
/// common, for example), or the edges form a cycle, the models' ladders cannot
/// be shared and the caller gets [`EffortUnavailable::Unmergeable`].
fn merge_ladders(
    ladders: &[&[String]],
    models: &[String],
) -> Result<Vec<String>, EffortUnavailable> {
    let mut tiers: Vec<String> = Vec::new();
    for ladder in ladders {
        for tier in *ladder {
            if !tiers.contains(tier) {
                tiers.push(tier.clone());
            }
        }
    }
    let count = tiers.len();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut indegree = vec![0usize; count];
    for ladder in ladders {
        for pair in ladder.windows(2) {
            let from = tiers
                .iter()
                .position(|tier| tier == &pair[0])
                .expect("the tier came from this ladder");
            let to = tiers
                .iter()
                .position(|tier| tier == &pair[1])
                .expect("the tier came from this ladder");
            if from != to && !edges[from].contains(&to) {
                edges[from].push(to);
                indegree[to] += 1;
            }
        }
    }

    let unmergeable = || EffortUnavailable::Unmergeable {
        models: models.to_vec(),
    };
    let mut order = Vec::with_capacity(count);
    let mut placed = vec![false; count];
    for _ in 0..count {
        let mut ready = (0..count).filter(|&index| !placed[index] && indegree[index] == 0);
        let Some(pick) = ready.next() else {
            // A cycle, or no root at all: no shared order exists.
            return Err(unmergeable());
        };
        if ready.next().is_some() {
            // Two tiers are incomparable: the ladders do not agree.
            return Err(unmergeable());
        }
        placed[pick] = true;
        order.push(tiers[pick].clone());
        for &next in &edges[pick] {
            indegree[next] -= 1;
        }
    }
    Ok(order)
}

/// Add one non-listed step kind to its footnote count.
fn count_not_listed(counts: &mut NotListed, kind: StepKind) {
    match kind {
        StepKind::Gate => counts.gates += 1,
        StepKind::Question => counts.questions += 1,
        StepKind::Merge => counts.merges += 1,
        StepKind::Summary => counts.summaries += 1,
        StepKind::Cleanup => counts.cleanups += 1,
        // Enabled harness steps are rows; disabled ones are counted by the
        // caller before this is reached.
        StepKind::Harness => {}
    }
}

fn push_count(parts: &mut Vec<String>, count: usize, one: &str, many: &str) {
    if count > 0 {
        parts.push(format!("{count} {}", if count == 1 { one } else { many }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::CatalogModelEntry;

    fn catalog(models: &[(&str, &[&str])]) -> Vec<CatalogEntry> {
        vec![CatalogEntry {
            id: "opencode-v2".to_owned(),
            label: "opencode v2".to_owned(),
            models: models
                .iter()
                .map(|(key, variants)| CatalogModelEntry {
                    key: (*key).to_owned(),
                    variants: variants
                        .iter()
                        .map(|variant| (*variant).to_owned())
                        .collect(),
                })
                .collect(),
            agents: Vec::new(),
        }]
    }

    fn harness_step(id: &str, model: &str, effort: Option<&str>) -> String {
        let effort = effort
            .map(|effort| format!("effort = \"{effort}\"\n"))
            .unwrap_or_default();
        format!(
            "[[step]]\nid = \"{id}\"\nkind = \"harness\"\nskill = \"code\"\n\
             harness = \"opencode-v2\"\nmodel = \"{model}\"\n{effort}\n"
        )
    }

    fn workflow(steps: &str) -> Workflow {
        let text = format!("schema = 3\nname = \"implement\"\nrevision = 1\n\n{steps}");
        let workflow = Workflow::parse(&text).expect("the fixture parses");
        workflow.validate().expect("the fixture is a valid graph");
        workflow
    }

    fn efforts(workflow: &Workflow) -> Vec<Option<&str>> {
        workflow
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Harness)
            .map(|step| step.effort.as_deref())
            .collect()
    }

    #[test]
    fn a_one_tier_drop_moves_every_explicit_effort_down() {
        let workflow = workflow(&format!(
            "{}{}{}",
            harness_step("analyze", "m/a", Some("max")),
            harness_step("code", "m/a", Some("low")),
            harness_step("review", "m/a", Some("high")),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let plan = plan(&workflow, &catalog, Some("high")).expect("the move resolves");

        assert_eq!(plan.ladder, vec!["low", "high", "max"]);
        assert_eq!(plan.default_tier, "max");
        assert_eq!(plan.tier, "high");
        assert_eq!(plan.shift, -1);
        assert_eq!(
            efforts(&plan.workflow),
            vec![Some("high"), Some("low"), Some("low")]
        );
        assert_eq!(
            plan.rows,
            vec![
                EffortRow {
                    step: "analyze".to_owned(),
                    per_task: false,
                    model: Some("m/a".to_owned()),
                    flow_effort: Some("max".to_owned()),
                    run_effort: Some("high".to_owned()),
                    notes: Vec::new(),
                },
                EffortRow {
                    step: "code".to_owned(),
                    per_task: false,
                    model: Some("m/a".to_owned()),
                    flow_effort: Some("low".to_owned()),
                    run_effort: Some("low".to_owned()),
                    notes: vec![EffortNote::AtLowest],
                },
                EffortRow {
                    step: "review".to_owned(),
                    per_task: false,
                    model: Some("m/a".to_owned()),
                    flow_effort: Some("high".to_owned()),
                    run_effort: Some("low".to_owned()),
                    notes: Vec::new(),
                },
            ]
        );
        assert_eq!(plan.changed_rows(), 2);
    }

    #[test]
    fn raising_the_knob_lifts_every_explicit_effort_and_clamps_at_the_top() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/short", Some("high")),
            harness_step("code", "m/long", Some("low")),
        ));
        let catalog = catalog(&[
            ("m/short", &["low", "high"]),
            ("m/long", &["low", "high", "max"]),
        ]);

        let plan = plan(&workflow, &catalog, Some("max")).expect("the move resolves");

        assert_eq!(plan.ladder, vec!["low", "high", "max"]);
        assert_eq!(plan.default_tier, "high");
        assert_eq!(plan.shift, 1);
        assert_eq!(plan.tier, "max");
        assert_eq!(efforts(&plan.workflow), vec![Some("high"), Some("high")]);
        assert_eq!(
            plan.rows[0].notes,
            vec![
                EffortNote::MissingTier {
                    tier: "max".to_owned()
                },
                EffortNote::AtHighest,
            ],
            "the short ladder lacks max and stays at its top; both are marked"
        );
        assert!(
            plan.rows[1].notes.is_empty(),
            "the long ladder reaches high"
        );
    }

    #[test]
    fn a_global_ladder_lets_a_missing_middle_tier_fall_to_the_nearest_one() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/short", Some("max")),
            harness_step("review", "m/long", Some("high")),
        ));
        let catalog = catalog(&[
            ("m/short", &["low", "high", "max"]),
            ("m/long", &["low", "medium", "high", "max"]),
        ]);

        let plan = plan(&workflow, &catalog, Some("medium")).expect("the move resolves");

        assert_eq!(plan.ladder, vec!["low", "medium", "high", "max"]);
        assert_eq!(plan.shift, -2);
        assert_eq!(efforts(&plan.workflow), vec![Some("low"), Some("low")]);
        assert_eq!(
            plan.rows[0].notes,
            vec![EffortNote::MissingTier {
                tier: "medium".to_owned()
            }],
            "the short ladder has no medium; its max step lands at low and says why"
        );
        assert_eq!(
            plan.rows[0].notes[0].text(),
            "no medium on this model",
            "the Breakdown note names the missing tier"
        );
        assert!(
            plan.rows[1].notes.is_empty(),
            "the long ladder reaches medium"
        );
    }

    #[test]
    fn ladders_merge_into_the_one_order_they_agree_on() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/short", Some("max")),
            harness_step("review", "m/long", Some("high")),
        ));
        let catalog = catalog(&[
            ("m/short", &["low", "high", "max"]),
            ("m/long", &["low", "medium", "high", "max"]),
        ]);

        let plan = plan(&workflow, &catalog, Some("high")).expect("the move resolves");

        assert_eq!(plan.ladder, vec!["low", "medium", "high", "max"]);
        assert_eq!(plan.default_tier, "max");
        assert_eq!(efforts(&plan.workflow), vec![Some("high"), Some("medium")]);
        assert!(plan.rows.iter().all(|row| row.notes.is_empty()));
    }

    #[test]
    fn every_effort_left_unset_is_unavailable() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", None),
            harness_step("code", "m/a", None),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let error = plan(&workflow, &catalog, Some("high")).expect_err("nothing to adjust");

        assert_eq!(error, EffortUnavailable::NoExplicitEffort);
        assert_eq!(
            error.to_string(),
            "This flow leaves every effort to the model default."
        );
    }

    #[test]
    fn a_flow_without_enabled_harness_steps_is_unavailable() {
        let workflow = workflow(
            "[[step]]\nid = \"check\"\nkind = \"gate\"\ncommand = \"true\"\ndepends_on = []\n",
        );
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        assert_eq!(
            plan(&workflow, &catalog, None).expect_err("no harness steps"),
            EffortUnavailable::NoHarnessSteps
        );
    }

    #[test]
    fn a_model_missing_from_the_catalog_is_named() {
        let workflow = workflow(&harness_step("analyze", "m/gone", Some("high")));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let error = plan(&workflow, &catalog, Some("max")).expect_err("the model is not cached");

        assert_eq!(
            error,
            EffortUnavailable::UnknownModel {
                step: "analyze".to_owned(),
                model: "m/gone".to_owned(),
                harness: Some("opencode-v2".to_owned()),
            }
        );
        assert!(error.to_string().contains("m/gone"));
        assert!(error.to_string().contains("opencode-v2"));
    }

    #[test]
    fn an_effort_its_model_does_not_publish_is_refused_not_substituted() {
        let workflow = workflow(&harness_step("analyze", "m/a", Some("xhigh")));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        assert_eq!(
            plan(&workflow, &catalog, Some("high")).expect_err("xhigh is not a variant"),
            EffortUnavailable::UnknownEffort {
                step: "analyze".to_owned(),
                effort: "xhigh".to_owned(),
                model: "m/a".to_owned(),
            }
        );
    }

    #[test]
    fn a_model_with_no_variants_is_named() {
        let workflow = workflow(&harness_step("analyze", "m/a", Some("high")));
        let catalog = catalog(&[("m/a", &[])]);

        assert_eq!(
            plan(&workflow, &catalog, Some("high")).expect_err("no variants"),
            EffortUnavailable::NoVariants {
                step: "analyze".to_owned(),
                model: "m/a".to_owned(),
            }
        );
    }

    #[test]
    fn ladders_that_never_order_each_other_together_are_refused() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", Some("high")),
            harness_step("code", "m/b", Some("high")),
        ));
        let catalog = catalog(&[("m/a", &["none", "high"]), ("m/b", &["low", "high", "max"])]);

        let error = plan(&workflow, &catalog, None).expect_err("none and low are incomparable");

        assert_eq!(
            error,
            EffortUnavailable::Unmergeable {
                models: vec!["opencode-v2:m/a".to_owned(), "opencode-v2:m/b".to_owned()],
            }
        );
        assert!(error.to_string().contains("m/a"));
        assert!(error.to_string().contains("m/b"));
    }

    #[test]
    fn a_shorter_ladder_is_a_subset_not_a_conflict() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", Some("max")),
            harness_step("code", "m/b", Some("high")),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"]), ("m/b", &["low", "high"])]);

        let plan = plan(&workflow, &catalog, Some("high")).expect("one shared order");

        assert_eq!(plan.ladder, vec!["low", "high", "max"]);
        assert_eq!(efforts(&plan.workflow), vec![Some("high"), Some("low")]);
    }

    #[test]
    fn a_tier_off_the_ladder_falls_back_to_the_flow_default() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", Some("max")),
            harness_step("code", "m/a", Some("low")),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let plan = plan(&workflow, &catalog, Some("off")).expect("falls back");

        assert_eq!((plan.tier.as_str(), plan.shift), ("max", 0));
        assert_eq!(plan.workflow, workflow);
        assert!(plan.rows.iter().all(|row| row.notes.is_empty()));
    }

    #[test]
    fn the_flow_default_keeps_every_step_as_declared() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", Some("max")),
            harness_step("code", "m/a", Some("low")),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let plan = plan(&workflow, &catalog, None).expect("the default resolves");

        assert_eq!(plan.tier, "max");
        assert_eq!(plan.shift, 0);
        assert_eq!(plan.workflow, workflow);
        assert_eq!(plan.changed_rows(), 0);
    }

    #[test]
    fn an_unset_effort_is_not_shifted_or_guessed() {
        let workflow = workflow(&format!(
            "{}{}",
            harness_step("analyze", "m/a", Some("max")),
            harness_step("code", "m/a", None),
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let plan = plan(&workflow, &catalog, Some("high")).expect("the move resolves");

        assert_eq!(efforts(&plan.workflow), vec![Some("high"), None]);
        let code = &plan.rows[1];
        assert_eq!(
            (code.flow_effort.as_deref(), code.run_effort.as_deref()),
            (None, None)
        );
        assert!(code.notes.is_empty());
    }

    #[test]
    fn disabled_harness_and_non_harness_steps_are_counted_not_listed() {
        let workflow = workflow(&format!(
            "{}{}{}{}{}{}{}",
            harness_step("analyze", "m/a", Some("max")),
            "[[step]]\nid = \"off\"\nkind = \"harness\"\nenabled = false\nmodel = \"m/a\"\n",
            "[[step]]\nid = \"check\"\nkind = \"gate\"\ncommand = \"true\"\n",
            "[[step]]\nid = \"approve\"\nkind = \"question\"\n",
            "[[step]]\nid = \"merge\"\nkind = \"merge\"\nper_task = true\n",
            "[[step]]\nid = \"summary\"\nkind = \"summary\"\n",
            "[[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\n",
        ));
        let catalog = catalog(&[("m/a", &["low", "high", "max"])]);

        let plan = plan(&workflow, &catalog, Some("high")).expect("the move resolves");

        assert_eq!(
            plan.rows
                .iter()
                .map(|row| row.step.as_str())
                .collect::<Vec<_>>(),
            vec!["analyze"],
            "only enabled harness steps are listed"
        );
        assert_eq!(
            plan.not_listed,
            NotListed {
                gates: 1,
                questions: 1,
                merges: 1,
                summaries: 1,
                cleanups: 1,
                disabled_harness: 1,
            }
        );
        assert_eq!(
            plan.not_listed.footnote().as_deref(),
            Some(
                "Not listed: 1 gate, 1 question, 1 merge, 1 summary, 1 cleanup and 1 disabled \
                 harness step."
            )
        );
    }

    #[test]
    fn an_explicit_harness_is_used_to_find_the_model() {
        let text = "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
                    [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"code\"\n\
                    harness = \"other\"\nmodel = \"m/a\"\neffort = \"max\"\n";
        let workflow = Workflow::parse(text).expect("parses");
        workflow.validate().expect("valid");
        let catalog = vec![
            CatalogEntry {
                id: "opencode-v2".to_owned(),
                label: "opencode v2".to_owned(),
                models: vec![CatalogModelEntry {
                    key: "m/a".to_owned(),
                    variants: vec!["low".to_owned(), "high".to_owned()],
                }],
                agents: Vec::new(),
            },
            CatalogEntry {
                id: "other".to_owned(),
                label: "other".to_owned(),
                models: vec![CatalogModelEntry {
                    key: "m/a".to_owned(),
                    variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
                }],
                agents: Vec::new(),
            },
        ];

        let plan =
            plan(&workflow, &catalog, Some("high")).expect("the named harness has the model");

        assert_eq!(efforts(&plan.workflow), vec![Some("high")]);
    }
}
