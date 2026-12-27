-- Rank narrow keys first. A hit can have lexical and semantic evidence at
-- different ranks, so the two streams must meet before the page boundary.
WITH lexical_candidates AS (
    SELECT b.id,
           CASE WHEN lower(r.label) = lower($1) THEN 4
                WHEN r.label ILIKE $2 ESCAPE '\' THEN 3
                WHEN r.text ILIKE $2 ESCAPE '\' THEN 2
                ELSE 1 END AS class,
           ts_rank_cd(r.search_vector, plainto_tsquery('simple', $1)) AS terms
      FROM inkcre.blocks b JOIN inkcre.block_lexical_records r ON r.block = b.id
     WHERE $2::text IS NOT NULL
       AND COALESCE(r.projected_block_updated_at = b.updated_at, r.updated_at >= b.updated_at)
       AND ($3::text IS NULL OR b.resolver = $3)
       AND ($4::integer IS NULL OR b.storage = $4)
       AND (lower(r.label) = lower($1) OR r.label ILIKE $2 ESCAPE '\'
            OR r.text ILIKE $2 ESCAPE '\'
            OR r.search_vector @@ plainto_tsquery('simple', $1))
), lexical AS (
    SELECT *, row_number() OVER (ORDER BY class DESC, terms DESC, id) AS position
      FROM lexical_candidates
), semantic_candidates AS (
    SELECT 'block' AS kind, b.id, 1 - (e.embedding <=> $5::vector) AS score
      FROM inkcre.blocks b JOIN inkcre.block_embeddings e ON e.block = b.id
     WHERE $10::boolean AND e.profile = $6 AND e.updated_at >= $7
       AND e.updated_at >= b.updated_at
       AND vector_dims(e.embedding) = $8 AND vector_norm(e.embedding) > 0
       AND ($3 IS NULL OR b.resolver = $3) AND ($4 IS NULL OR b.storage = $4)
    UNION ALL
    SELECT 'relation', r.id, 1 - (e.embedding <=> $5::vector)
      FROM inkcre.relations r JOIN inkcre.relation_embeddings e ON e.relation = r.id
      JOIN inkcre.blocks f ON f.id = r.from_ JOIN inkcre.blocks t ON t.id = r.to_
     WHERE $11::boolean AND $3 IS NULL AND $4 IS NULL
       AND e.profile = $6 AND e.updated_at >= $7 AND e.updated_at >= r.updated_at
       AND e.updated_at >= f.updated_at AND e.updated_at >= t.updated_at
       AND vector_dims(e.embedding) = $8 AND vector_norm(e.embedding) > 0
), semantic AS (
    SELECT *, row_number() OVER (ORDER BY score DESC, kind, id) AS position
      FROM semantic_candidates WHERE $9::float8 IS NULL OR score >= $9
), page AS (
    SELECT COALESCE(s.kind, 'block') AS kind, COALESCE(l.id, s.id) AS id,
           l.class, (l.class + l.terms)::float8 AS lexical_score, s.score,
           COALESCE(1.0::float8 / (60 + l.position), 0)
           + COALESCE(1.0::float8 / (60 + s.position), 0) AS fused_score
      FROM lexical l FULL JOIN semantic s ON l.id = s.id AND s.kind = 'block'
     ORDER BY fused_score DESC, kind, id
     LIMIT $12 OFFSET $13
)
SELECT p.kind,
       CASE WHEN p.kind = 'block' THEN to_jsonb(b) ELSE to_jsonb(r) END AS entity,
       p.class, p.lexical_score, p.score, projection.label,
       CASE WHEN p.class IS NOT NULL THEN projection.text END AS text
  FROM page p
  LEFT JOIN inkcre.blocks b ON p.kind = 'block' AND b.id = p.id
  LEFT JOIN inkcre.relations r ON p.kind = 'relation' AND r.id = p.id
  LEFT JOIN inkcre.block_lexical_records projection
         ON p.kind = 'block' AND projection.block = p.id
        AND COALESCE(projection.projected_block_updated_at = b.updated_at,
                     projection.updated_at >= b.updated_at)
 ORDER BY p.fused_score DESC, p.kind, p.id
