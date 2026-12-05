-- Per-host pre-arrival message templates (#134)
CREATE TABLE message_template (
    id UUID PRIMARY KEY,
    owner_user_id UUID NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_message_template_title_len CHECK (char_length(trim(title)) BETWEEN 1 AND 100),
    CONSTRAINT chk_message_template_body_len CHECK (char_length(trim(body)) BETWEEN 1 AND 2000)
);

CREATE INDEX idx_message_template_owner ON message_template(owner_user_id, title ASC);
