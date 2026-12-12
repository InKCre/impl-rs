INSERT INTO inkcre.block_lexical_records AS r
    (block, label, text, search_vector, projected_block_updated_at, shallow_projection_at)
SELECT id, $2, $3, setweight(to_tsvector('simple', $2), 'A')
    || setweight(to_tsvector('simple', coalesce($3, '')), 'D'),
    updated_at, CASE WHEN $5 THEN CURRENT_TIMESTAMP END
FROM inkcre.blocks
WHERE id = $1 AND updated_at = $4
FOR UPDATE
ON CONFLICT (block) DO UPDATE SET
    label = EXCLUDED.label, text = EXCLUDED.text, search_vector = EXCLUDED.search_vector,
    projected_block_updated_at = EXCLUDED.projected_block_updated_at,
    shallow_projection_at = EXCLUDED.shallow_projection_at,
    updated_at = CURRENT_TIMESTAMP
WHERE r.updated_at < $6 OR NOT $5 OR r.projected_block_updated_at IS DISTINCT FROM EXCLUDED.projected_block_updated_at
