//! Routing: which agent each new message goes to. One job per target: an existing thread's owner,
//! or a new agent for one author's posts. Pure: dispatch reads the inputs and delivers the jobs.

use indexmap::IndexMap;
use serde_json::Value;

use crate::discord::{self, id_of};
use crate::read::Answer;
use crate::state::State;

#[derive(Default, Clone)]
pub(crate) struct Job {
    pub owner: Option<String>,
    pub roots: Vec<String>,
    pub title: Option<String>,
    pub posts: Vec<Value>,
    pub context: Vec<Value>,
    pub replies: Vec<(String, Value)>,
    pub answers: Vec<Answer>,
    /// (channel, message) that shows this job's status.
    pub heads: Vec<(String, String)>,
    pub body: String,
    pub images: Vec<Value>,
    /// Structured copy of `body` for clients (`onBehalfOf.items`), one per message.
    pub items: Vec<Value>,
}

/// Builds the jobs for one pass, and the context replies held for a later run (nothing to ride
/// with yet).
pub(crate) fn route(
    state: &State,
    channel_id: &str,
    channel: &[Value],
    replies: &[(String, Value)],
    picked: &[Answer],
    allowed: &[String],
) -> (IndexMap<String, Job>, Vec<String>) {
    let channel_id = channel_id.to_owned();
    // A post already handed to an agent is not sent twice.
    let human: Vec<Value> = channel
        .iter()
        .filter(|m| {
            !discord::is_bot(m)
                && (allowed.is_empty() || allowed.iter().any(|a| a == discord::author_id(m)))
                && state.agent_of(id_of(m)).is_none()
        })
        .cloned()
        .collect();
    let mut jobs: IndexMap<String, Job> = IndexMap::new();
    fn thread_job<'a>(
        jobs: &'a mut IndexMap<String, Job>,
        state: &State,
        root: &str,
    ) -> &'a mut Job {
        jobs.entry(format!("thread:{root}")).or_insert_with(|| Job {
            owner: state.agent_of(root),
            roots: vec![root.to_owned()],
            ..Default::default()
        })
    }
    for (root, m) in replies {
        let j = thread_job(&mut jobs, state, root);
        j.replies.push((root.clone(), m.clone()));
        j.heads = vec![(
            state.thread_of(root).unwrap_or_else(|| root.clone()),
            id_of(m).to_owned(),
        )];
    }
    for a in picked {
        thread_job(&mut jobs, state, &a.root_id)
            .answers
            .push(a.clone());
    }
    // A follow-up from the same author to a post whose agent hasn't opened a thread yet joins
    // that agent.
    let pending: Vec<(String, Option<String>)> = state
        .ledger
        .iter()
        .filter(|(_, v)| v.open == Some(true) && v.agent_id.is_some() && v.thread_id.is_none())
        .map(|(k, v)| (k.clone(), v.author_id.clone()))
        .collect();
    for m in &human {
        if discord::reply_to_user(m) {
            continue;
        }
        let author = discord::author_id(m);
        let prior = pending
            .iter()
            .rev()
            .find(|(_, a)| a.as_deref() == Some(author));
        let j = match prior {
            Some((root, _)) => thread_job(&mut jobs, state, root),
            None => jobs.entry(format!("post:{author}")).or_insert_with(|| Job {
                title: Some(discord::text(m)),
                ..Default::default()
            }),
        };
        j.posts.push(m.clone());
        j.heads = vec![(channel_id.clone(), id_of(m).to_owned())];
    }
    // A reply to another person is context for what it answers: a post in this batch, else
    // the thread of the post it quotes, else this batch's first new agent. With none of those
    // it waits for the next run.
    let mut held: Vec<String> = Vec::new();
    for m in human.iter().filter(|m| discord::reply_to_user(m)) {
        let r = m["referenced_message"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let key = jobs
            .iter()
            .find(|(_, x)| x.posts.iter().any(|p| id_of(p) == r))
            .map(|(k, _)| k.clone())
            .or_else(|| {
                state.agent_of(&r).map(|_| {
                    thread_job(&mut jobs, state, &r);
                    format!("thread:{r}")
                })
            })
            .or_else(|| {
                jobs.iter()
                    .find(|(_, x)| !x.posts.is_empty() && x.owner.is_none())
                    .map(|(k, _)| k.clone())
            });
        match key {
            Some(k) => jobs.get_mut(&k).unwrap().context.push(m.clone()),
            None => held.push(id_of(m).to_owned()),
        }
    }
    jobs.retain(|_, j| !j.posts.is_empty() || !j.replies.is_empty() || !j.answers.is_empty());
    (jobs, held)
}
