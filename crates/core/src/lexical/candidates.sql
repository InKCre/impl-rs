SELECT b.*, COALESCE($2::timestamptz IS NULL AND r.shallow_projection_at = r.updated_at
    AND r.projected_block_updated_at = b.updated_at, false) AS shallow
FROM inkcre.blocks b
LEFT JOIN inkcre.block_lexical_records r ON r.block = b.id
WHERE b.id > $1
  AND ($2 IS NULL OR b.created_at <= $2)
  AND (r.projected_block_updated_at IS DISTINCT FROM b.updated_at
       OR ($2 IS NULL AND r.shallow_projection_at = r.updated_at)
       OR r.updated_at < $2)
ORDER BY b.id
LIMIT $3
