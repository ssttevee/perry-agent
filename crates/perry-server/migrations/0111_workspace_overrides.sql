-- WI-111: per-workspace overrides of the image and the resource limits.
-- NULL means "use the instance value from [docker] in the server config".
-- `runner_image` is not an override: it records the image of the last container that was created.
ALTER TABLE workspaces ADD COLUMN image_override TEXT;
ALTER TABLE workspaces ADD COLUMN cpus_override REAL;
ALTER TABLE workspaces ADD COLUMN memory_override TEXT;
