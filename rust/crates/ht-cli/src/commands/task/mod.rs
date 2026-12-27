pub mod assign;
pub mod follow;
pub mod list;
pub mod read;
pub mod waiting;
pub mod write;

use clap::Subcommand;
use ht_api::tasks::TaskTarget;
use ht_core::ids::CommentId;
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value, json};

use super::positive;
use super::resolve::{self, Task, TaskRef};
use assign::{AssignArgs, UnassignArgs};
use follow::FollowArgs;
use list::{SearchArgs, TaskListArgs};
use read::{
    AgentLogArgs, ContextArgs, GetArgs, LinkArgs, MoveArgs, MoveBoardArgs, RelationArgs, RestoreArgs, TicketArgs,
    TreeArgs,
};
use waiting::{BlockerCommentArgs, WaitingOnArgs};
use write::{CreateArgs, UpdateArgs};

const LINK_FORMAT: &str = "https://app.hypertask.ai/detail/project-{projectId}/{uniqueIndex}";

#[derive(Subcommand, Debug)]
pub enum TaskCommand {
    #[command(about = "List tasks with filters")]
    List(Box<TaskListArgs>),
    #[command(about = "List the highest-priority unleased tasks in a project")]
    Next {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, allow_hyphen_values = true, value_name = "value", help = "Label name or ID filter")]
        label: Option<String>,
    },
    #[command(aliases = ["show", "view"], about = "Get task details")]
    Get(GetArgs),
    #[command(name = "agent-log", about = "Read a ticket's agent activity log, newest first (read-only)")]
    AgentLog(AgentLogArgs),
    #[command(name = "description-history", about = "List a task's saved description versions")]
    DescriptionHistory(TicketArgs),
    #[command(name = "description-restore", about = "Restore a task description from a saved version")]
    DescriptionRestore(RestoreArgs),
    #[command(about = "Get a read-only task context pack for agent sessions")]
    Context(ContextArgs),
    #[command(about = "Show full parent/subtask hierarchy for a task")]
    Tree(TreeArgs),
    #[command(about = "Link two tasks by numeric ID or ticket number")]
    Link(LinkArgs),
    #[command(about = "Remove the relation between two tasks by numeric ID or ticket number")]
    Unlink(RelationArgs),
    #[command(about = "List relations for a task")]
    Relations(TicketArgs),
    #[command(about = "Find semantically related tasks")]
    Related(TicketArgs),
    #[command(about = "Create a new task")]
    Create(Box<CreateArgs>),
    #[command(about = "Update a task")]
    Update(Box<UpdateArgs>),
    #[command(about = "Assign a user or agent to a task (idempotent: repeat assign is a no-op)")]
    Assign(Box<AssignArgs>),
    #[command(about = "Remove a user or agent from task assignees")]
    Unassign(Box<UnassignArgs>),
    #[command(name = "waiting-on", about = "Set the waiting person, or clear both person and comment blocker")]
    WaitingOn(WaitingOnArgs),
    #[command(
        name = "blocker-comment",
        about = "Mark or clear the blocking comment without changing the waiting person"
    )]
    BlockerComment(BlockerCommentArgs),
    #[command(about = "Follow, star or set a reminder on a task for yourself")]
    Follow(FollowArgs),
    #[command(name = "move-to-inbox", about = "Route a task into a project member's inbox")]
    MoveToInbox {
        #[arg(value_name = "ticket")]
        ticket: String,
        #[arg(long, value_name = "id", help = "Recipient user ID (must be a member of the task's project)")]
        user: Option<String>,
        #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
        project: Option<String>,
    },
    #[command(about = "Move a task to a section, or with --to to another project")]
    Move(Box<MoveArgs>),
    #[command(name = "move-board", alias = "move-project", about = "Move task to a different project/board")]
    MoveBoard(MoveBoardArgs),
    #[command(about = "Search tasks")]
    Search(SearchArgs),
}

pub fn run(api: &dyn Api, command: &TaskCommand) -> Result<Value, CliError> {
    match command {
        TaskCommand::List(args) => list::list(api, args),
        TaskCommand::Next { project, label } => {
            let mut path = Query::new("/mcp/tasks/next");
            path.add("project_id", project).add_opt("labels", label.as_deref());
            api.get(path.as_str())
        }
        TaskCommand::Get(args) => read::get(api, args),
        TaskCommand::AgentLog(args) => read::agent_log(api, args),
        TaskCommand::DescriptionHistory(args) => read::ticket_read(api, args, "/mcp/tasks/description-versions"),
        TaskCommand::DescriptionRestore(args) => read::restore(api, args),
        TaskCommand::Context(args) => read::context(api, args),
        TaskCommand::Tree(args) => read::tree(api, args),
        TaskCommand::Link(args) => read::link(api, args),
        TaskCommand::Unlink(args) => read::unlink(api, args),
        TaskCommand::Relations(args) => read::ticket_read(api, args, "/mcp/tasks/relations"),
        TaskCommand::Related(args) => read::related(api, args),
        TaskCommand::Create(args) => write::create(api, args),
        TaskCommand::Update(args) => write::update(api, args),
        TaskCommand::Assign(args) => assign::assign(api, args),
        TaskCommand::Unassign(args) => assign::unassign(api, args),
        TaskCommand::WaitingOn(args) => waiting::waiting_on(api, args),
        TaskCommand::BlockerComment(args) => waiting::blocker_comment(api, args),
        TaskCommand::Follow(args) => follow::follow(api, args),
        TaskCommand::MoveToInbox { ticket, user, project } => {
            let mut body = Ticket::new(api, ticket, project.as_deref())?.body()?;
            if let Some(user) = user {
                body.insert("user_id".into(), positive(user, "user")?.into());
            }
            api.post("/mcp/inbox/move", Some(&body.into()))
        }
        TaskCommand::Move(args) => read::move_task(api, args),
        TaskCommand::MoveBoard(args) => read::move_board(api, args),
        TaskCommand::Search(args) => list::search(api, args),
    }
}

pub struct Ticket<'a> {
    api: &'a dyn Api,
    reference: TaskRef,
    project: Option<&'a str>,
    resolved: Option<Task>,
    checked_write: bool,
}

impl<'a> Ticket<'a> {
    pub fn new(api: &'a dyn Api, text: &str, project: Option<&'a str>) -> Result<Self, CliError> {
        Ok(Self { api, reference: TaskRef::parse(text)?, project, resolved: None, checked_write: false })
    }

    pub fn task(&mut self) -> Result<Task, CliError> {
        if let Some(found) = &self.resolved {
            return Ok(found.clone());
        }
        let found = resolve::task(self.api, &self.reference, self.project)?;
        self.resolved = Some(found.clone());
        Ok(found)
    }

    pub fn bare_number(&self) -> Option<&str> {
        match &self.reference {
            TaskRef::Bare(number) => Some(number),
            TaskRef::Link { .. } | TaskRef::Internal(_) | TaskRef::Ticket(_) => None,
        }
    }

    fn resolves_by_id(&self) -> bool {
        matches!(self.reference, TaskRef::Bare(_)) && self.project.is_some()
    }

    fn target(&mut self) -> Result<TaskTarget, CliError> {
        if self.resolves_by_id() {
            return Ok(TaskTarget::Id { task_id: self.task()?.id });
        }
        self.reference.target(self.project)
    }

    /// The task as a read names it, with a bare number resolved to its task id.
    pub fn lookup_target(&mut self) -> Result<TaskTarget, CliError> {
        if self.bare_number().is_none() {
            return self.target();
        }
        Ok(TaskTarget::Id { task_id: self.task()?.id })
    }

    /// The task as a write names it, after refusing a bare number that could mean another task.
    pub fn write_target(&mut self) -> Result<TaskTarget, CliError> {
        self.check_write()?;
        self.target()
    }

    pub fn query(&mut self, base: &str) -> Result<Query, CliError> {
        let mut path = Query::new(base);
        self.target()?.add_query(&mut path);
        Ok(path)
    }

    pub fn body(&mut self) -> Result<Map<String, Value>, CliError> {
        let target = ht_api::body(&self.write_target()?)?;
        let Value::Object(body) = target else { return Err(invalid("a task target is not an object")) };
        Ok(body)
    }

    pub fn check_write(&mut self) -> Result<(), CliError> {
        if !self.checked_write {
            resolve::refuse_bare_write(self.api, &self.reference, self.project)?;
            self.checked_write = true;
        }
        Ok(())
    }

    pub fn attach(&self, comment: Option<&CommentId>, inputs: &[String]) -> Result<Value, CliError> {
        super::attachments::upload(self.api, &self.reference, self.project, comment, inputs)
    }
}

pub fn positive_id(text: &str, label: &str) -> Result<i64, CliError> {
    i64::try_from(positive(text, label)?).map_err(|_| super::usage(format!("{label} is too large")))
}

pub fn invalid(what: &str) -> CliError {
    CliError::Server(format!("the server returned an invalid response: {what}"))
}

pub fn insert_text(body: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        body.insert(key.into(), value.into());
    }
}

pub fn add_link(task: &mut Value) -> Result<(), CliError> {
    let Some(row) = task.as_object_mut() else { return Err(invalid("a task is not an object")) };
    let (Some(ticket), Some(project)) = (row.get("ticketNumber").and_then(Value::as_str), row.get("projectId")) else {
        return Ok(());
    };
    let Some(project) = project.as_i64() else { return Ok(()) };
    let index = match row.get("uniqueIndex") {
        Some(index) => index.as_i64(),
        None => ticket.rsplit_once('-').and_then(|(_, number)| number.parse().ok()),
    };
    if let Some(index) = index.filter(|index| *index > 0 && project > 0) {
        let url = format!("https://app.hypertask.ai/detail/project-{project}/{index}");
        row.insert("link".into(), json!({"url": url, "format": LINK_FORMAT, "example": url}));
    }
    Ok(())
}

pub fn with_task_link(mut reply: Value) -> Result<Value, CliError> {
    if let Some(task) = reply.get_mut("task") {
        add_link(task)?;
    }
    Ok(reply)
}

#[cfg(test)]
pub mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use super::with_task_link;
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    pub type Sent = (String, String, Option<Value>);
    pub type Case<'a, T> = (&'a [&'a str], &'a [(u16, &'a str)], T);

    pub fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, ht_core::CliError>, Vec<Sent>) {
        let api = FakeApi::new(replies);
        let full = [&["hypertask", "tasks"][..], args].concat();
        let Command::Task { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        let result = super::run(&api, &command);
        let sent = api.calls().into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body));
        (result, sent.collect())
    }

    pub fn sent(args: &[&str], replies: &[(u16, &str)]) -> Vec<Sent> {
        let (result, calls) = run(args, replies);
        result.unwrap();
        calls
    }

    pub fn last(args: &[&str], replies: &[(u16, &str)]) -> Sent {
        sent(args, replies).pop().unwrap()
    }

    pub fn refused(args: &[&str], replies: &[(u16, &str)]) -> (u8, usize) {
        let (result, calls) = run(args, replies);
        (result.unwrap_err().exit_code(), calls.len())
    }

    pub fn get(path: &str) -> Sent {
        ("GET".into(), path.into(), None)
    }

    pub fn post(path: &str, body: Value) -> Sent {
        ("POST".into(), path.into(), Some(body))
    }

    #[test]
    fn write_replies_gain_the_ticket_link() {
        let linked = with_task_link(json!({"success": true, "task": {"ticketNumber": "HTPR-5827", "projectId": 15}}));
        let url = "https://app.hypertask.ai/detail/project-15/5827";
        let link = json!({"url": url, "format": super::LINK_FORMAT, "example": url});
        assert_eq!(linked.unwrap()["task"]["link"], link);
        let moved = with_task_link(json!({"task": {"ticketNumber": "INAI-19", "uniqueIndex": 1668, "projectId": 339}}));
        assert_eq!(moved.unwrap()["task"]["link"]["url"], "https://app.hypertask.ai/detail/project-339/1668");
        assert_eq!(with_task_link(json!({"task": {"ticketNumber": "X-1"}})).unwrap()["task"].get("link"), None);
        assert_eq!(with_task_link(json!({"task": 1})).unwrap_err().exit_code(), 7);
    }

    #[test]
    fn next_and_move_to_inbox_use_their_routes() {
        let next = last(&["next", "--project", "15", "--label", "bug"], &[]);
        assert_eq!(next, get("/mcp/tasks/next?project_id=15&labels=bug"));
        let inbox = last(&["move-to-inbox", "HTPR-8409", "--project", "15", "--user", "7"], &[]);
        let body = json!({"ticket_number": "HTPR-8409", "project_id": 15, "user_id": 7});
        assert_eq!(inbox, post("/mcp/inbox/move", body));
    }
}
