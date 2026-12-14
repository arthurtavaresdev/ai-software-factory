import { ticketStatusLabel, runStatusLabel, stepStatusLabel } from '@/lib/format';
import type { StepStatus, TicketStatus } from '@/types/factory';

import { Badge, Pulse, type Tone } from './Badge';

const ticketTones: Record<TicketStatus, Tone> = {
    pending: 'neutral',
    in_progress: 'info',
    ready_for_review: 'success',
    blocked: 'warning',
    failed: 'danger',
};

const runTones: Record<string, Tone> = {
    running: 'info',
    completed: 'success',
    failed: 'danger',
    canceled: 'warning',
    terminated: 'warning',
    timed_out: 'danger',
    blocked: 'warning',
};

const stepTones: Record<StepStatus, Tone> = {
    running: 'info',
    completed: 'success',
    rate_limited: 'warning',
    failed: 'danger',
};

export function TicketStatusBadge({ status }: { status: TicketStatus | null }) {
    if (!status) {
        return <Badge>Aguardando</Badge>;
    }
    return (
        <Badge tone={ticketTones[status]}>
            {status === 'in_progress' && <Pulse />}
            {ticketStatusLabel[status]}
        </Badge>
    );
}

export function RunStatusBadge({ status }: { status: string }) {
    return (
        <Badge tone={runTones[status] ?? 'neutral'}>
            {status === 'running' && <Pulse />}
            {runStatusLabel[status] ?? status}
        </Badge>
    );
}

export function StepStatusBadge({ status }: { status: StepStatus }) {
    return (
        <Badge tone={stepTones[status]}>
            {status === 'running' && <Pulse />}
            {stepStatusLabel[status]}
        </Badge>
    );
}

export function SeverityBadge({ severity }: { severity: string }) {
    const value = severity.toLowerCase();
    const tone: Tone = value === 'critical' || value === 'high' ? 'danger' : value === 'medium' ? 'warning' : 'neutral';
    return <Badge tone={tone}>{value}</Badge>;
}
