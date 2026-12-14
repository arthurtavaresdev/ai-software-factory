export type TicketStatus = 'pending' | 'in_progress' | 'ready_for_review' | 'blocked' | 'failed';
export type StepKind = 'implement' | 'fix' | 'review' | 'quality_gates' | 'publish';
export type StepStatus = 'running' | 'completed' | 'rate_limited' | 'failed';

export interface Counts {
    ready_for_review: number;
    blocked: number;
    failed: number;
    in_progress: number;
    pending: number;
    waiting: number;
}

export interface RunSummary {
    run_id: string;
    status: string;
    stage: string | null;
    started_at: number | null;
    finished_at: number | null;
    counts: Counts;
    temporal_url: string | null;
}

export interface ReviewFinding {
    severity: string;
    message: string;
    file: string | null;
    line: number | null;
}

export interface AgentUsage {
    input_tokens: number;
    output_tokens: number;
    cache_read_tokens: number;
    cost_usd: number | null;
    duration_ms: number;
    turns: number;
}

export interface TicketStep {
    index: number;
    kind: StepKind;
    profile: string | null;
    status: StepStatus;
    summary: string;
    findings: ReviewFinding[];
    transcript: string | null;
    usage: AgentUsage | null;
    started_at: number;
    finished_at: number | null;
}

export interface TicketCard {
    task_id: string;
    display_id: string;
    name: string;
    url: string | null;
    status: TicketStatus | null;
    stage: string;
    agent: string | null;
    corrections: number;
    change_url: string | null;
    test_summary: string | null;
    summary: string | null;
    findings: number;
    blocking_findings: number;
    temporal_url: string | null;
}

export interface PlannedCard {
    task_id: string;
    display_id: string;
    name: string;
    url: string;
    reason: string | null;
}

export interface CooldownCard {
    profile: string;
    until: number;
}

export interface ProfileUsage {
    profile: string;
    runs: number;
    completed: number;
    rate_limited: number;
    failed: number;
    input_tokens: number;
    output_tokens: number;
    cache_read_tokens: number;
    cost_usd: number;
    duration_ms: number;
    cooldown_until: number | null;
}

export interface ActiveWork {
    run_id: string;
    task_id: string;
    display_id: string;
    name: string;
    stage: string;
    agent: string | null;
    since: number | null;
    temporal_url: string | null;
}

export interface PullRequestCard {
    run_id: string;
    task_id: string;
    display_id: string;
    name: string;
    url: string;
    branch: string | null;
    base_branch: string | null;
    finished_at: number | null;
}

export type EntryKind = 'text' | 'thinking' | 'tool_call' | 'tool_result' | 'command' | 'error' | 'system';

export interface TranscriptEntry {
    kind: EntryKind;
    title: string;
    body: string;
}

export interface OpenTask {
    id: string;
    display_id: string;
    name: string;
    status: string;
    status_color: string | null;
    squad: string | null;
    list: string | null;
    url: string;
    repository: string | null;
    parent_id: string | null;
    updated_at: number | null;
    ready: boolean;
    done: boolean;
    subtasks: OpenTask[];
}

export interface TaskListing {
    tasks: OpenTask[];
    error: string | null;
}
