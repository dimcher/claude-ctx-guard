"""Optional meaning-based search for recall, fused with the keyword search.

With `recall_vectors` on, each stored chunk also gets a small vector from a local model2vec model,
kept as a float32 BLOB in the `vectors` table beside the chunk's rowid. A lookup embeds the prompt,
scores it against the vectors in scope by cosine and merges that ranking with the FTS5 ranking by
reciprocal rank fusion. A chunk found by meaning alone must beat MIN_COSINE.

Only the standard library is imported here. model2vec and numpy are imported by load_embedder, and
only when the setting is on, the package is installed and the model is already in the local cache:
no model is ever downloaded from a hook. An embedder is any callable that takes a list of texts and
returns one list of floats per text.
"""

import array
import contextlib
import glob
import heapq
import importlib.util
import io
import math
import operator
import os
import time

import ctx_guard_recall

DEFAULT_MODEL = "minishlab/potion-base-8M"
REQUIRED_MODULES = ("model2vec", "numpy")
MIN_COSINE = 0.4
RRF_K = 60
MAX_MEANING_ONLY = 1
EMBED_BATCH = 16
EMBED_CHARS = 4000
FLOAT_BYTES = 4
NO_RANK = float("inf")
FETCH_HINT = "claude-ctx-guard-config recall vectors fetch"
INSERT_VECTOR = "INSERT OR REPLACE INTO vectors(rowid, vec) VALUES (?, ?)"
MISSING_ROWS = (
    "SELECT c.rowid, c.text FROM chunks c LEFT JOIN vectors v ON v.rowid = c.rowid "
    "WHERE v.rowid IS NULL ORDER BY c.rowid DESC LIMIT ?"
)
SCOPE_VECTORS = "SELECT rowid, vec FROM vectors WHERE rowid IN (SELECT rowid FROM chunks WHERE "
CHUNK_ROW = "SELECT source, origin, text, ?, rowid, session_id FROM chunks WHERE rowid = ?"


def missing_module():
    """The name of the first required package that is not installed, or None."""
    for name in REQUIRED_MODULES:
        if importlib.util.find_spec(name) is None:
            return name
    return None


def hub_cache_dir():
    """The folder Hugging Face tools keep downloaded models in."""
    explicit = os.environ.get("HF_HUB_CACHE")
    if explicit:
        return explicit
    cache_root = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    home = os.environ.get("HF_HOME") or os.path.join(cache_root, "huggingface")
    return os.path.join(home, "hub")


def model_cached(name):
    """True when the model is a folder on disk or its weights are already in the hub cache."""
    if os.path.isdir(name):
        return True
    folder = os.path.join(hub_cache_dir(), "models--" + name.replace("/", "--"))
    return bool(glob.glob(os.path.join(folder, "snapshots", "*", "model.safetensors")))


def unavailable_reason(name):
    """Why vectors cannot be used right now, or None when they can."""
    absent = missing_module()
    if absent:
        return f"{absent} is not installed (pip install model2vec)"
    if not model_cached(name):
        return f"model {name} is not in the local cache (run {FETCH_HINT})"
    return None


@contextlib.contextmanager
def quiet_stdout():
    """Keep anything a library prints off the hook's own output."""
    with contextlib.redirect_stdout(io.StringIO()):
        yield


class StaticEmbedder:
    """A model2vec model as an embedder."""

    def __init__(self, model):
        self.model = model

    def __call__(self, texts):
        with quiet_stdout():
            matrix = self.model.encode(list(texts), show_progress_bar=False)
        return matrix.tolist()


def load_embedder(name, offline=True):
    """The model2vec model as an embedder. The hook leaves offline on, so it never goes to the network."""
    if offline:
        os.environ["HF_HUB_OFFLINE"] = "1"
    with quiet_stdout():
        from model2vec import StaticModel

        return StaticEmbedder(StaticModel.from_pretrained(name))


def normalized(vector):
    """The vector scaled to length one as an array of float32; all zeros stays all zeros."""
    length = math.sqrt(sum(value * value for value in vector))
    scale = 1.0 / length if length else 0.0
    return array.array("f", (value * scale for value in vector))


def unpacked(blob):
    values = array.array("f")
    values.frombytes(blob)
    return values


def dot(left, right):
    return sum(map(operator.mul, left, right))


def embedded(embedder, texts):
    """One normalized vector per text."""
    return [normalized(vector) for vector in embedder([text[:EMBED_CHARS] for text in texts])]


def stored_model(conn):
    row = conn.execute("SELECT value FROM meta WHERE key = 'vector_model'").fetchone()
    return row[0] if row else None


def ensure_model(conn, model):
    """Keep only vectors made by this model: a different model drops them all, to be made again."""
    if stored_model(conn) == model:
        return
    with conn:
        conn.execute("DELETE FROM vectors")
        conn.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('vector_model', ?)", (model,))


def vector_count(conn):
    return conn.execute("SELECT count(*) FROM vectors").fetchone()[0]


def embed_batch(conn, embedder, rows):
    """Store a vector for each (rowid, text) row in one transaction."""
    vectors = embedded(embedder, [text for _, text in rows])
    with conn:
        conn.executemany(
            INSERT_VECTOR, [(rowid, vec.tobytes()) for (rowid, _), vec in zip(rows, vectors)]
        )


def embed_missing(conn, embedder, deadline, batch=EMBED_BATCH, minimum_batches=0):
    """Give the newest chunks without a vector one, until the deadline. Returns how many were done.

    minimum_batches batches are made even when the deadline has passed, so a model that was just loaded does some work.
    """
    done = batches = 0
    while batches < minimum_batches or time.monotonic() < deadline:
        rows = conn.execute(MISSING_ROWS, (batch,)).fetchall()
        if not rows:
            break
        embed_batch(conn, embedder, rows)
        done += len(rows)
        batches += 1
    return done


def scope_vectors(conn, scope):
    """(rowid, unit vector) for each chunk in scope that has a vector."""
    sql = f"{SCOPE_VECTORS}{scope.where})"
    return [(rowid, unpacked(blob)) for rowid, blob in conn.execute(sql, scope.args)]


def cosine_ranking(conn, scope, query_vector):
    """(rowid, cosine) for the chunks in scope, best first. Vectors of another size are skipped."""
    size = len(query_vector)
    scored = (
        (rowid, dot(query_vector, vector))
        for rowid, vector in scope_vectors(conn, scope)
        if len(vector) == size
    )
    return heapq.nlargest(ctx_guard_recall.CANDIDATE_LIMIT, scored, key=operator.itemgetter(1))


def reciprocal_rank_scores(*rankings):
    """Reciprocal rank fusion: each ranking, a list of ids best first, adds 1 / (RRF_K + position)."""
    scores = {}
    for ranking in rankings:
        for position, rowid in enumerate(ranking, 1):
            scores[rowid] = scores.get(rowid, 0.0) + 1.0 / (RRF_K + position)
    return scores


def fused_order(keyword_ids, vector_ids):
    """(id, fused score) best first; equal scores go to the keyword ranking first."""
    scores = reciprocal_rank_scores(keyword_ids, vector_ids)
    keyword_position = {rowid: place for place, rowid in enumerate(keyword_ids)}
    vector_position = {rowid: place for place, rowid in enumerate(vector_ids)}
    order = sorted(
        scores,
        key=lambda rowid: (
            -scores[rowid],
            keyword_position.get(rowid, NO_RANK),
            vector_position.get(rowid, NO_RANK),
        ),
    )
    return [(rowid, scores[rowid]) for rowid in order]


def chunk_hit(conn, rowid, score, prompt):
    """The Hit for a chunk found by meaning alone."""
    tokenizer = ctx_guard_recall.stored_tokenizer(conn) or ctx_guard_recall.UNICODE61
    row = conn.execute(CHUNK_ROW, (score, rowid)).fetchone()
    terms = ctx_guard_recall.prompt_terms(prompt, tokenizer)
    return None if row is None else ctx_guard_recall.make_hit(row, terms, tokenizer)


def fused_hit(conn, known, rowid, score, prompt):
    """The keyword Hit for the rowid with the fused score, or the Hit of a chunk found by meaning alone."""
    if rowid in known:
        return known[rowid]._replace(score=score)
    return chunk_hit(conn, rowid, score, prompt)


def within_meaning_cap(order, known):
    """The fused order with at most MAX_MEANING_ONLY chunks that the keyword search did not find."""
    kept, meaning_only = [], 0
    for rowid, score in order:
        if rowid not in known:
            meaning_only += 1
        if rowid in known or meaning_only <= MAX_MEANING_ONLY:
            kept.append((rowid, score))
    return kept


def fused_hits(conn, prompt, keyword_hits, passing, limit):
    """The top limit Hits of the keyword hits and the passing (rowid, cosine) pairs, fused."""
    known = {hit.rowid: hit for hit in keyword_hits}
    order = fused_order([hit.rowid for hit in keyword_hits], [rowid for rowid, _ in passing])
    top = within_meaning_cap(order, known)[:limit]
    hits = [fused_hit(conn, known, rowid, score, prompt) for rowid, score in top]
    return [hit for hit in hits if hit is not None]


class Vectors:
    """The embedder, its model name and the cosine floor, used as the lookup's ranker.

    Calling it with the keyword hits of one scope returns the fused hits. The prompt is embedded
    once however many scopes are searched. Any failure to embed leaves the keyword hits as they are.
    """

    def __init__(self, embedder, model=DEFAULT_MODEL, min_cosine=MIN_COSINE):
        self.embedder = embedder
        self.model = model
        self.min_cosine = min_cosine
        self.remembered = {}

    def query_vector(self, prompt):
        if prompt not in self.remembered:
            self.remembered[prompt] = embedded(self.embedder, [prompt])[0]
        return self.remembered[prompt]

    def passing(self, conn, scope, prompt):
        """(rowid, cosine) in scope that reach the floor, best first."""
        ranking = cosine_ranking(conn, scope, self.query_vector(prompt))
        return [(rowid, cosine) for rowid, cosine in ranking if cosine >= self.min_cosine]

    def __call__(self, conn, scope, prompt, keyword_hits, limit):
        ensure_model(conn, self.model)
        try:
            passing = self.passing(conn, scope, prompt)
        except Exception:
            return keyword_hits[:limit]
        return fused_hits(conn, prompt, keyword_hits, passing, limit)

    def meaning_only(self, conn, scope, prompt, limit):
        """The hits by meaning alone, for measuring: no keyword ranking and no vague-prompt guard."""
        return fused_hits(conn, prompt, [], self.passing(conn, scope, prompt), limit)


def snapshot_folder(name):
    """The local folder of a model after a download: the hub cache entry, or the folder itself."""
    from huggingface_hub import snapshot_download

    return snapshot_download(name)


def folder_bytes(folder):
    total = 0
    for root, _, names in os.walk(folder, followlinks=True):
        total += sum(os.path.getsize(os.path.join(root, entry)) for entry in names)
    return total


def fetch_model(name):
    """Download the model into the hub cache on purpose. Returns (folder, size in bytes)."""
    absent = missing_module()
    if absent:
        raise ImportError(f"{absent} is not installed (pip install model2vec)")
    os.environ.pop("HF_HUB_OFFLINE", None)
    folder = snapshot_folder(name)
    return folder, folder_bytes(folder)
