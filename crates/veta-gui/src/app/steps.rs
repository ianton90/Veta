//! Applied steps: editing them and computing their results.

use super::*;

/// Opens a step's settings dialog: given the document and the step's index.
type StepEditor = Box<dyn FnOnce(&mut App, DocumentId, usize) -> Task<Message>>;

/// How to open the settings dialog of a step, for the kinds that have one.
/// Every kind is listed, so a new one must be decided on here.
fn step_editor(step: &Op) -> Option<StepEditor> {
    use veta_core::transforms::cast::Cast;
    use veta_core::transforms::split::{Merge, Split};
    use veta_core::transforms::text::Replace;
    let editor: StepEditor = match step.clone() {
        Op::InsertColumn {
            name,
            data_type,
            at,
        } => {
            let dialog = ColumnDialog::add(at).with_name(&name).with_type(&data_type);
            Box::new(move |app, id, i| app.open_column_dialog(id, dialog, Some(i)))
        }
        Op::Rename { names } if names.len() == 1 => {
            let (from, to) = names[0].clone();
            let dialog = ColumnDialog::rename(from).with_name(&to);
            Box::new(move |app, id, i| app.open_column_dialog(id, dialog, Some(i)))
        }
        Op::AddField {
            column,
            path,
            name,
            data_type,
        } => {
            let dialog = ColumnDialog::add_field(column, path)
                .with_name(&name)
                .with_type(&data_type);
            Box::new(move |app, id, i| app.open_column_dialog(id, dialog, Some(i)))
        }
        Op::Filter { condition } => {
            Box::new(move |app, id, i| app.open_filter_dialog(id, Some((i, condition))))
        }
        Op::Sort { keys, nulls_first } => {
            Box::new(move |app, id, i| app.open_sort_dialog(id, Some((i, keys, nulls_first))))
        }
        Op::Cast {
            column,
            to,
            options,
        } => {
            let cast = Cast {
                column,
                to,
                options,
            };
            Box::new(move |app, id, i| app.open_cast_dialog(id, Some((i, cast))))
        }
        Op::Replace {
            column,
            find,
            with,
            whole_cell,
            case_sensitive,
        } => {
            let replace = Replace {
                column,
                find,
                with,
                whole_cell,
                case_sensitive,
            };
            Box::new(move |app, id, i| app.open_replace_dialog(id, Some((i, replace))))
        }
        Op::FormatText { columns, op } => {
            Box::new(move |app, id, i| app.open_format_dialog(id, Some((i, columns, op))))
        }
        Op::Split { column, by, keep } => {
            let split = Split { column, by, keep };
            Box::new(move |app, id, i| app.open_split_dialog(id, Some((i, split))))
        }
        Op::MergeColumns {
            columns,
            separator,
            name,
        } => {
            let merge = Merge {
                columns,
                separator,
                name,
            };
            Box::new(move |app, id, i| app.open_merge_dialog(id, Some((i, merge))))
        }
        Op::ApplyFormula {
            name,
            formula,
            invalid,
        } => {
            let step = (name, formula, invalid);
            Box::new(move |app, id, i| app.open_custom_dialog(id, Some((i, step)), None))
        }
        Op::CombineColumns { columns, name } => {
            Box::new(move |app, id, i| app.open_combine_dialog(id, Some((i, columns, name))))
        }
        Op::Implode { keys, columns } => {
            Box::new(move |app, id, i| app.open_collect_dialog(id, Some((i, keys, columns))))
        }
        Op::ReadParquet { .. }
        | Op::ReadCsv { .. }
        | Op::ReadJson { .. }
        | Op::Data
        | Op::KeepColumns { .. }
        | Op::DropColumns { .. }
        | Op::Rename { .. }
        | Op::MoveColumns { .. }
        | Op::ReorderColumns { .. }
        | Op::FillNull { .. }
        | Op::Unnest { .. }
        | Op::UnnestAll { .. }
        | Op::Explode { .. }
        | Op::RemoveField { .. }
        | Op::Shift { .. }
        | Op::ShiftAll { .. }
        | Op::Reverse
        | Op::Sample { .. }
        | Op::InsertRows { .. }
        | Op::KeepRows { .. }
        | Op::DropRows { .. }
        | Op::DropNulls { .. }
        | Op::Unique { .. }
        | Op::Buffer
        | Op::Set { .. }
        | Op::SetMetadata { .. }
        | Op::SetWriterSettings { .. } => return None,
    };
    Some(editor)
}

/// Whether the step settings dialog exists for this kind of step.
pub(crate) fn step_dialog_supported(step: &Op) -> bool {
    step_editor(step).is_some()
}

/// Numbers background jobs, to match their messages.
static NEXT_JOB: AtomicU64 = AtomicU64::new(0);

impl App {
    /// Messages about applied steps and their computation.
    pub(crate) fn steps_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Step(message) => {
                if let Some(Dialog::Step {
                    document,
                    dialog,
                    replace,
                }) = &mut self.dialog
                {
                    let (id, replace) = (*document, *replace);
                    let cancel = dialog.cancels(&message);
                    // A function put into the formula: keep typing there.
                    let inserted = matches!(
                        message,
                        StepMessage::Custom(dialogs::CustomMessage::Functions(
                            crate::panes::FunctionsMessage::Insert(..)
                        ))
                    );
                    if let Some(step) = dialog.update(message) {
                        if let Err(e) = self.add_or_replace(id, replace, step) {
                            let unshown = match &mut self.dialog {
                                Some(Dialog::Step { dialog, .. }) => dialog.set_error(e),
                                _ => Some(e),
                            };
                            self.errors.extend(unshown);
                        }
                    } else if cancel {
                        self.dialog = None;
                    } else if inserted {
                        return iced::widget::operation::focus(dialogs::EXPRESSION_ID);
                    }
                }
            }
            Message::FormulaPreview(generation, outcome) => {
                if let Some(Dialog::Step { dialog, .. }) = &mut self.dialog {
                    dialog.preview_done(generation, outcome);
                }
            }
            Message::ComputeProgress(id, job, progress) => {
                if let Some(c) = &mut self.computing
                    && c.document == id
                    && c.job == job
                {
                    c.progress = progress;
                }
            }
            Message::ComputeDone(id, job, result) => {
                let Some(c) = self.computing.take_if(|c| c.document == id && c.job == job) else {
                    return Task::none();
                };
                match c.target {
                    Target::View => {
                        let failure = result
                            .err()
                            .or_else(|| self.tab(id).and_then(|t| t.grid.filter_failure()));
                        match failure {
                            Some(e) => {
                                self.clear_filter(id);
                                let error = crate::i18n::errors::error_text(&e);
                                self.errors
                                    .push(tr_with("ST_MSG_FILTER_FAILED", &[("error", &error)]));
                            }
                            None => self.grid_do(id, |grid, doc| grid.filter_computed(doc)),
                        }
                    }
                    Target::Document => {
                        if let Some(doc) = self.workbook.get_mut(id) {
                            doc.bump_revision();
                        }
                        self.after_compute(id);
                        self.refresh(id);
                    }
                    Target::Check => self.after_check(id, result),
                }
            }
            Message::CancelCompute => {
                if let Some(c) = self.computing.take() {
                    c.cancel.store(true, Ordering::Relaxed);
                    if c.target == Target::View {
                        self.clear_filter(c.document);
                    } else if c.target == Target::Check {
                        // The error column stays.
                        if let Some(doc) = self.workbook.get_mut(c.document) {
                            doc.drop_check();
                        }
                    } else if let Some(doc) = self.workbook.get_mut(c.document) {
                        // Undo the change that started it, or else drop
                        // the step.
                        if !doc.undo() {
                            let _ = doc.execute(Command::RemoveStep { index: c.step });
                        }
                        self.refresh(c.document);
                    }
                }
            }
            Message::PreviewStep(id, level) => {
                self.commit_edit_or_drop();
                self.grid_do(id, |grid, doc| {
                    let preview = (level < doc.evaluated_steps()).then_some(level);
                    grid.set_preview(preview, doc);
                });
            }
            Message::ToggleStep(id, index) => {
                if let Some(tab) = self.tab_mut(id)
                    && !tab.expanded_steps.remove(&index)
                {
                    tab.expanded_steps.insert(index);
                }
            }
            Message::RemoveStep(_) | Message::MoveStep(..) | Message::EditStep(_)
                if self.active.is_some_and(|id| !self.steps_changeable(id)) =>
            {
                if let Some(id) = self.active {
                    self.not_editable(id);
                }
            }
            Message::RemoveStep(index) => {
                if let Some(id) = self.active {
                    self.change_steps(id, index, Command::RemoveStep { index });
                }
            }
            Message::MoveStep(from, to) => {
                if let Some(id) = self.active {
                    self.change_steps(id, from.min(to), Command::MoveStep { from, to });
                }
            }
            Message::EditStep(index) => {
                if let Some(id) = self.active {
                    return self.edit_step(id, index);
                }
            }
            Message::ConfirmStep(yes) => {
                if let Some(Dialog::ConfirmStep { document, command }) = self.dialog.take()
                    && yes
                {
                    self.execute(document, command);
                }
            }
            _ => unreachable!("not a steps message"),
        }
        Task::none()
    }

    /// Opens a dialog that adds a step, or edits the step at `replace`.
    /// `dialog` previewing its formula on the input of a step at `level`
    /// (the grid's rows in sight when that is the data shown).
    pub(crate) fn with_preview(
        &self,
        id: DocumentId,
        dialog: CustomDialog,
        level: usize,
    ) -> CustomDialog {
        let Some(doc) = self.workbook.get(id) else {
            return dialog;
        };
        let grid = self.tab(id).map(|t| &t.grid);
        let in_sight = level == doc.evaluated_steps()
            && grid.is_some_and(|g| g.preview().is_none() && g.filter().is_none());
        let first_row = grid.map_or(0, |g| g.first_row());
        dialog.with_preview(doc.frame_at(level), first_row, in_sight)
    }

    /// Computes the open dialog's formula preview on its own thread, once
    /// asked for (#236).
    pub(crate) fn schedule_preview(&mut self) -> Task<Message> {
        let Some(Dialog::Step { dialog, .. }) = &mut self.dialog else {
            return Task::none();
        };
        let Some(job) = dialog.preview_job() else {
            return Task::none();
        };
        let generation = job.generation;
        let (sender, receiver) = iced::futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            if let Some(outcome) = job.run() {
                let _ = sender.send(outcome);
            }
        });
        // A preview overtaken by a newer one sends nothing.
        Task::perform(receiver, move |outcome| outcome.ok())
            .and_then(move |outcome| Task::done(Message::FormulaPreview(generation, outcome)))
    }

    pub(crate) fn open_step_dialog(
        &mut self,
        id: DocumentId,
        dialog: impl StepDialog + 'static,
        replace: Option<usize>,
    ) {
        self.edit = None;
        self.dialog = Some(Dialog::Step {
            document: id,
            dialog: Box::new(dialog),
            replace,
        });
    }

    /// Opens the settings dialog of the step at `index`, if its kind has
    /// one.
    fn edit_step(&mut self, id: DocumentId, index: usize) -> Task<Message> {
        let editor = self
            .workbook
            .get(id)
            .and_then(|d| d.steps().get(index))
            .and_then(step_editor);
        match editor {
            Some(open) => open(self, id, index),
            None => Task::none(),
        }
    }

    /// Runs a step-list command, first asking if later steps refer to rows
    /// by position (they may then apply to different rows).
    pub(crate) fn change_steps(&mut self, id: DocumentId, from: usize, command: Command) {
        let positional_after = self
            .workbook
            .get(id)
            .is_some_and(|d| d.steps().iter().skip(from + 1).any(is_positional));
        if positional_after {
            self.dialog = Some(Dialog::ConfirmStep {
                document: id,
                command,
            });
        } else {
            self.execute(id, command);
        }
    }

    /// Closes the step dialog and adds `steps`, or replaces step `replace`
    /// with them. A new filter becomes the temporary filter view instead.
    /// An error adding the steps is returned, and the dialog stays open.
    pub(crate) fn add_or_replace(
        &mut self,
        id: DocumentId,
        replace: Option<usize>,
        mut steps: Vec<Op>,
    ) -> Result<(), String> {
        if let Some(index) = replace {
            self.dialog = None;
            if steps.len() == 1 {
                let step = steps.remove(0);
                self.change_steps(id, index, Command::ReplaceStep { index, step });
            }
            return Ok(());
        }
        if let [Op::Filter { condition }] = &steps[..] {
            self.set_view_filter(id, condition)?;
            self.dialog = None;
            return Ok(());
        }
        let Some(doc) = self.workbook.get_mut(id) else {
            return Ok(());
        };
        // An inserted column is selected.
        let inserted = match &steps[..] {
            [Op::InsertColumn { at, .. }] => Some(*at),
            _ => None,
        };
        let command = match steps.len() {
            1 => Command::AddStep(steps.remove(0)),
            _ => Command::AppendSteps(steps),
        };
        let added = matches!(command, Command::AddStep(_));
        doc.execute(command).map_err(|e| error_text(&e))?;
        if added {
            doc.check_errors();
        }
        self.dialog = None;
        self.refresh(id);
        if let Some(at) = inserted {
            self.select_columns(id, at..at + 1);
        }
        Ok(())
    }

    /// Reacts to a document's steps running: a failure is reported.
    pub(crate) fn after_compute(&mut self, id: DocumentId) {
        let Some(doc) = self.workbook.get(id) else {
            return;
        };
        if let Status::Broken { step, error } = doc.status() {
            let label = doc
                .steps()
                .get(step)
                .map(crate::i18n::model::step_name)
                .unwrap_or_default();
            self.errors.push(tr_with(
                "ST_MSG_STOPPED_AT_STEP",
                &[
                    ("n", &(step + 1)),
                    ("step", &label),
                    ("error", &crate::i18n::errors::error_text(&error)),
                ],
            ));
        }
    }

    /// Takes the count of a new cast's error column: an empty column is
    /// dropped (the cast then fails on such values); otherwise the user is
    /// told how many values it keeps.
    fn after_check(&mut self, id: DocumentId, result: veta_core::Result<Option<u64>>) {
        let Some(doc) = self.workbook.get_mut(id) else {
            return;
        };
        let Ok(Some(values)) = result else {
            doc.drop_check();
            return;
        };
        if let Some((column, values)) = doc.settle_check(values) {
            self.errors.push(tr_with(
                "ST_MSG_VALUES_KEPT",
                &[("n", &values), ("column", &column)],
            ));
        }
        self.refresh(id);
    }

    /// Starts the next step to run in the background if none is running,
    /// and stops a running one whose result is no longer wanted.
    pub(crate) fn schedule_compute(&mut self) -> Task<Message> {
        if let Some(c) = &self.computing {
            let wanted = match c.target {
                Target::Document => self
                    .workbook
                    .get(c.document)
                    .is_some_and(|d| d.wants(&c.frame, c.step)),
                Target::View => self
                    .tab(c.document)
                    .is_some_and(|t| t.grid.filter_wants(&c.frame)),
                Target::Check => self
                    .workbook
                    .get(c.document)
                    .is_some_and(|d| d.wants_check(&c.frame)),
            };
            if !wanted {
                c.cancel.store(true, Ordering::Relaxed);
                self.computing = None;
            }
        }
        if self.computing.is_some() {
            return Task::none();
        }
        // The active document first.
        let mut order: Vec<DocumentId> = self.tabs.iter().map(|t| t.id).collect();
        order.sort_by_key(|id| Some(*id) != self.active);
        for id in order {
            if let Some(job) = self.workbook.get(id).and_then(Document::compute_job) {
                return self.start_compute(id, Target::Document, job);
            }
            if let Some(job) = self.tab(id).and_then(|t| t.grid.filter_job()) {
                return self.start_compute(id, Target::View, job);
            }
            if let Some(job) = self.workbook.get(id).and_then(Document::check_job) {
                return self.start_compute(id, Target::Check, job);
            }
        }
        Task::none()
    }

    fn start_compute(&mut self, id: DocumentId, target: Target, job: ComputeJob) -> Task<Message> {
        let number = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.computing = Some(Computing {
            document: id,
            target,
            job: number,
            frame: job.frame.clone(),
            step: job.step,
            progress: 0.0,
            cancel: cancel.clone(),
        });
        // Tests run the job themselves (`finish_job`), so a step doesn't
        // finish behind their back.
        if cfg!(test) {
            return Task::none();
        }
        let (sender, receiver) = iced::futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            let mut reported = 0.0;
            let result = job.run(&mut |progress| {
                if progress - reported >= 0.01 {
                    reported = progress;
                    let _ = sender.unbounded_send(Message::ComputeProgress(id, number, progress));
                }
                !cancel.load(Ordering::Relaxed)
            });
            if !cancel.load(Ordering::Relaxed) {
                let _ = sender.unbounded_send(Message::ComputeDone(id, number, result));
            }
        });
        Task::run(receiver, |message| message)
    }
}
