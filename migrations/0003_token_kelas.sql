CREATE TABLE exam_tokens (
  exam_id INTEGER PRIMARY KEY REFERENCES exams(id) ON DELETE CASCADE,
  token TEXT NOT NULL
);
-- Tanpa baris = ujian untuk semua kelas.
CREATE TABLE exam_classes (
  exam_id INTEGER NOT NULL REFERENCES exams(id) ON DELETE CASCADE,
  class TEXT NOT NULL COLLATE NOCASE,
  PRIMARY KEY (exam_id, class)
);
CREATE TABLE api_tokens (
  token_hash TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  device_id TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX idx_api_tokens_user ON api_tokens(user_id);
CREATE INDEX idx_exam_questions_question ON exam_questions(question_id);
CREATE INDEX idx_attempts_open ON exam_attempts(deadline_at) WHERE finished_at IS NULL;
CREATE INDEX idx_students_class ON students(class);
