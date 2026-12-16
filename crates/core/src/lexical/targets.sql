, hits AS (
    SELECT candidates.*, row_number() OVER (ORDER BY class DESC, terms DESC, id) AS pos
    FROM candidates
), claims AS (
    SELECT hits.id, owner.id AS target
    FROM hits
    JOIN inkcre.relations edge ON edge.to_ = hits.id
    JOIN inkcre.blocks owner ON owner.id = edge.from_
    WHERE edge.content = 'core.representation.original'
       OR (owner.resolver = 'extensions.mail.email.v1'
           AND hits.resolver IN ('core.text.v1', 'core.html.v1',
                                 'extensions.mail.newsletter_text.v1', 'extensions.mail.newsletter_html.v1')
           AND CASE WHEN pg_input_is_valid(edge.content, 'jsonb')
                    THEN edge.content::jsonb @> '{"role":"body"}'::jsonb ELSE false END)
), unique_claims AS (
    SELECT id, min(target) AS target
    FROM claims GROUP BY id HAVING min(target) = max(target)
), targets AS (
    SELECT hits.*, coalesce(unique_claims.target, hits.id) AS target
    FROM hits LEFT JOIN unique_claims USING (id)
), selected AS (
    SELECT target, min(pos) AS best FROM targets GROUP BY target ORDER BY best LIMIT $5
)
SELECT selected.target, nullif(owner_label.label, '') AS owner_label,
       evidence.id, record.label, record.text, evidence.evidence,
       (evidence.class + evidence.terms)::double precision AS rank
FROM selected
JOIN inkcre.blocks owner ON owner.id = selected.target
LEFT JOIN inkcre.block_lexical_records owner_label
    ON owner_label.block = owner.id AND owner_label.projected_block_updated_at = owner.updated_at
CROSS JOIN LATERAL (
    SELECT * FROM targets WHERE targets.target = selected.target
    ORDER BY pos LIMIT $6
) evidence
JOIN inkcre.block_lexical_records record ON record.block = evidence.id
ORDER BY selected.best, evidence.pos
