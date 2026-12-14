import type { StepKind, StepStatus, TicketStatus } from '@/types/factory';

const dateTime = new Intl.DateTimeFormat('pt-BR', { dateStyle: 'short', timeStyle: 'medium' });
const integer = new Intl.NumberFormat('pt-BR');
const currency = new Intl.NumberFormat('pt-BR', { style: 'currency', currency: 'USD', maximumFractionDigits: 2 });

export function formatTime(epoch: number | null | undefined): string {
    return epoch ? dateTime.format(new Date(epoch * 1000)) : '—';
}

export function formatDuration(seconds: number | null | undefined): string {
    if (seconds === null || seconds === undefined || seconds < 0) {
        return '—';
    }
    const hours = Math.floor(seconds / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    const rest = Math.floor(seconds % 60);
    if (hours > 0) {
        return `${hours}h ${minutes}min`;
    }
    if (minutes > 0) {
        return `${minutes}min ${rest}s`;
    }
    return `${rest}s`;
}

export function elapsed(start: number | null | undefined, end: number | null | undefined): string {
    if (!start) {
        return '—';
    }
    return formatDuration((end ?? Date.now() / 1000) - start);
}

export function formatNumber(value: number): string {
    return integer.format(value);
}

export function formatCost(value: number | null | undefined): string {
    return value ? currency.format(value) : '—';
}

export const ticketStatusLabel: Record<TicketStatus, string> = {
    pending: 'Na fila',
    in_progress: 'Em andamento',
    ready_for_review: 'Pronto para revisão',
    blocked: 'Bloqueado',
    failed: 'Falhou',
};

export const runStatusLabel: Record<string, string> = {
    running: 'Em andamento',
    completed: 'Concluída',
    failed: 'Falhou',
    canceled: 'Cancelada',
    terminated: 'Encerrada',
    timed_out: 'Expirou',
    paused: 'Pausada',
    continued_as_new: 'Continuada',
    unknown: 'Desconhecido',
    blocked: 'Bloqueada',
};

export const stepKindLabel: Record<StepKind, string> = {
    implement: 'Implementação',
    fix: 'Correção',
    review: 'Revisão',
    quality_gates: 'Quality gates',
    publish: 'Publicação',
    address_comments: 'Comentários da revisão',
    reply: 'Respostas às threads',
};

export const stepStatusLabel: Record<StepStatus, string> = {
    running: 'Em andamento',
    completed: 'Concluída',
    rate_limited: 'Limite de uso',
    failed: 'Falhou',
};

const stageLabels: Record<string, string> = {
    queued: 'na fila',
    starting: 'iniciando',
    running: 'em execução',
    marking_in_development: 'marcando em desenvolvimento',
    preparing_workspace: 'preparando o worktree',
    implement: 'implementando',
    fix: 'corrigindo',
    review: 'revisando',
    quality_gates: 'rodando os quality gates',
    publishing: 'publicando a PR',
    syncing_workspace: 'atualizando o worktree com a PR',
    address_comments: 'tratando os comentários',
    pushing: 'enviando o commit',
    replying: 'respondendo as threads',
    commenting_ticket: 'comentando no ticket',
    marking_ready_for_review: 'marcando pronto para revisão',
    marking_blocked: 'marcando bloqueio',
    stack_stopped: 'pilha interrompida',
    loading_backlog: 'carregando o backlog',
    executing: 'executando os tickets',
    writing_report: 'escrevendo o relatório',
    completed: 'concluída',
    done: 'concluído',
};

export function stageLabel(stage: string | null | undefined): string {
    if (!stage) {
        return '—';
    }
    const waiting = /^waiting_rate_limit_(\d+)s$/.exec(stage);
    if (waiting) {
        return `aguardando o fim do limite de uso (${formatDuration(Number(waiting[1]))})`;
    }
    return stageLabels[stage] ?? stage.replaceAll('_', ' ');
}

export function isBlocking(severity: string): boolean {
    return !['info', 'low'].includes(severity.toLowerCase());
}
