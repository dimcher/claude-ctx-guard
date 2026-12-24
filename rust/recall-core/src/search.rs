use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};

use crate::db::stored_tokenizer_name;
use crate::error::Result;
use crate::text::{covers_enough_terms, found_terms, match_expression, prompt_terms, Hit};

const CANDIDATE_LIMIT: i64 = 200;
const COMMON_TERM_FRACTION: f64 = 0.2;
const MIN_CHUNKS_FOR_RARITY: i64 = 10;

/// Which rows a lookup reads: an SQL condition on the chunks table and its arguments.
pub struct Scope {
    pub clause: &'static str,
    pub args: Vec<String>,
}

pub fn every_session() -> Scope {
    Scope {
        clause: "1 = 1",
        args: Vec::new(),
    }
}

pub fn session_scope(session: &str) -> Scope {
    Scope {
        clause: "session_id = ?",
        args: vec![session.to_string()],
    }
}

fn others_scope(session: &str, project: &str) -> Scope {
    Scope {
        clause: "session_id != ? AND project = ?",
        args: vec![session.to_string(), project.to_string()],
    }
}

fn text_params(first: Option<String>, scope: &Scope, last: Option<i64>) -> Vec<Value> {
    let mut values: Vec<Value> = first.into_iter().map(Value::Text).collect();
    values.extend(scope.args.iter().cloned().map(Value::Text));
    values.extend(last.map(Value::Integer));
    values
}

fn search_sql(scope: &Scope) -> String {
    format!(
        "SELECT source, origin, text, -bm25(chunks), rowid, session_id FROM chunks WHERE chunks MATCH ? AND {} ORDER BY bm25(chunks) LIMIT ?",
        scope.clause
    )
}

pub fn scope_chunk_count(conn: &Connection, scope: &Scope) -> Result<i64> {
    let sql = format!("SELECT count(*) FROM chunks WHERE {}", scope.clause);
    let count = conn.query_row(
        &sql,
        params_from_iter(text_params(None, scope, None)),
        |r| r.get::<_, i64>(0),
    )?;
    Ok(count)
}

fn term_chunk_count(conn: &Connection, scope: &Scope, term: &str) -> Result<i64> {
    let sql = format!(
        "SELECT count(*) FROM chunks WHERE chunks MATCH ? AND {}",
        scope.clause
    );
    let expression = match_expression(&[term.to_string()]);
    let values = text_params(Some(expression), scope, None);
    let count = conn.query_row(&sql, params_from_iter(values), |r| r.get::<_, i64>(0))?;
    Ok(count)
}

fn distinctive_terms(conn: &Connection, scope: &Scope, terms: Vec<String>) -> Result<Vec<String>> {
    let total = scope_chunk_count(conn, scope)?;
    if total < MIN_CHUNKS_FOR_RARITY {
        return Ok(terms);
    }
    let ceiling = total as f64 * COMMON_TERM_FRACTION;
    let mut kept = Vec::new();
    for term in terms {
        if term_chunk_count(conn, scope, &term)? as f64 <= ceiling {
            kept.push(term);
        }
    }
    Ok(kept)
}

fn candidate_terms(
    conn: &Connection,
    scope: &Scope,
    prompt: &str,
    tokenizer: &str,
    strict: bool,
) -> Result<Vec<String>> {
    let terms = prompt_terms(prompt, tokenizer);
    if strict {
        distinctive_terms(conn, scope, terms)
    } else {
        Ok(terms)
    }
}

fn make_hit(row: &rusqlite::Row, terms: &[String], tokenizer: &str) -> rusqlite::Result<Hit> {
    let text: String = row.get(2)?;
    let matched = found_terms(&text, terms, tokenizer).len();
    Ok(Hit {
        source: row.get(0)?,
        origin: row.get(1)?,
        score: row.get(3)?,
        rowid: row.get(4)?,
        session: row.get(5)?,
        text,
        terms: terms.to_vec(),
        matched,
        tokenizer: tokenizer.to_string(),
    })
}

fn candidate_hits(
    conn: &Connection,
    scope: &Scope,
    terms: &[String],
    tokenizer: &str,
) -> Result<Vec<Hit>> {
    let values = text_params(Some(match_expression(terms)), scope, Some(CANDIDATE_LIMIT));
    let mut statement = conn.prepare(&search_sql(scope))?;
    let rows = statement.query_map(params_from_iter(values), |row| {
        make_hit(row, terms, tokenizer)
    })?;
    let hits = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(hits)
}

fn scoped_hits(
    conn: &Connection,
    scope: &Scope,
    prompt: &str,
    limit: usize,
    strict: bool,
) -> Result<Vec<Hit>> {
    let tokenizer = stored_tokenizer_name(conn)?;
    let terms = candidate_terms(conn, scope, prompt, tokenizer, strict)?;
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let hits = candidate_hits(conn, scope, &terms, tokenizer)?;
    let kept = hits
        .into_iter()
        .filter(|hit| !strict || covers_enough_terms(&hit.text, &terms, tokenizer));
    Ok(kept.take(limit).collect())
}

/// Up to limit chunks that match the prompt: this session's best first, then the project's other sessions.
pub fn query(
    conn: &Connection,
    session: &str,
    prompt: &str,
    limit: usize,
    project: Option<&str>,
) -> Result<Vec<Hit>> {
    let mut hits = scoped_hits(conn, &session_scope(session), prompt, limit, true)?;
    if let Some(project) = project.filter(|name| !name.is_empty()) {
        if hits.len() < limit {
            let free = limit - hits.len();
            let others = others_scope(session, project);
            hits.extend(scoped_hits(conn, &others, prompt, free, true)?);
        }
    }
    Ok(hits)
}

/// Up to limit chunks from any session that match the prompt, for a lookup run by hand.
pub fn search(conn: &Connection, prompt: &str, limit: usize, strict: bool) -> Result<Vec<Hit>> {
    scoped_hits(conn, &every_session(), prompt, limit, strict)
}
