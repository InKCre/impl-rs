WITH source AS (
    SELECT id, updated_at FROM inkcre.blocks
    WHERE id = $1 AND updated_at = $2
    FOR UPDATE
)
UPDATE inkcre.block_lexical_records AS r
SET shallow_projection_at = NULL
FROM source AS b
WHERE r.block = b.id AND r.projected_block_updated_at = b.updated_at
  AND r.shallow_projection_at = r.updated_at
