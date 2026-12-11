import { Link, usePoll } from '@inertiajs/react';

import { Badge } from '@/components/Badge';
import { Card, Empty, Stat } from '@/components/Card';
import { RunStatusBadge, TicketStatusBadge } from '@/components/Status';
import { DashboardLayout, External } from '@/layouts/Dashboard';
import { elapsed, formatTime, stageLabel } from '@/lib/format';
import type { CooldownCard, PlannedCard, RunSummary, TicketCard } from '@/types/factory';

interface Props {
    run: RunSummary;
    live: boolean;
    tickets: TicketCard[];
    waiting: PlannedCard[];
    blocked: PlannedCard[];
    cooldowns: CooldownCard[];
    report_available: boolean;
    notice: string | null;
}

export default function Run({ run, live, tickets, waiting, blocked, cooldowns, report_available, notice }: Props) {
    usePoll(5000, {}, { autoStart: live });

    return (
        <DashboardLayout title={run.run_id} crumbs={[{ label: run.run_id }]}>
            <div className="flex flex-wrap items-center gap-3">
                <h1 className="text-lg font-semibold">{run.run_id}</h1>
                <RunStatusBadge status={run.status} />
                <span className="text-sm text-zinc-500 dark:text-zinc-400">{stageLabel(run.stage)}</span>
                {run.temporal_url && (
                    <span className="text-sm">
                        <External href={run.temporal_url}>Abrir no Temporal</External>
                    </span>
                )}
            </div>

            {notice && (
                <div className="rounded-lg bg-amber-50 px-4 py-3 text-sm text-amber-900 ring-1 ring-amber-200 dark:bg-amber-950 dark:text-amber-200 dark:ring-amber-900">
                    {notice}
                </div>
            )}

            <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                <Stat label="Início" value={formatTime(run.started_at)} />
                <Stat label="Duração" value={elapsed(run.started_at, run.finished_at)} />
                <Stat label="Prontos para revisão" value={run.counts.ready_for_review} />
                <Stat label="Bloqueados ou com falha" value={run.counts.blocked + run.counts.failed} />
            </dl>

            {cooldowns.length > 0 && (
                <div className="flex flex-wrap items-center gap-2 text-sm">
                    <span className="text-zinc-500 dark:text-zinc-400">Perfis em cooldown:</span>
                    {cooldowns.map((cooldown) => (
                        <Badge key={cooldown.profile} tone="warning">
                            {cooldown.profile} até {formatTime(cooldown.until)}
                        </Badge>
                    ))}
                </div>
            )}

            <Card title="Tickets">
                {tickets.length === 0 ? (
                    <Empty>Nenhum ticket pronto para desenvolvimento nesta rodada.</Empty>
                ) : (
                    <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                        {tickets.map((ticket) => (
                            <li key={ticket.task_id} className="flex flex-col gap-2 py-3 first:pt-0 last:pb-0">
                                <div className="flex flex-wrap items-center gap-3">
                                    <Link
                                        href={`/runs/${run.run_id}/tickets/${ticket.task_id}`}
                                        className="font-medium hover:underline"
                                    >
                                        {ticket.display_id} {ticket.name}
                                    </Link>
                                    <TicketStatusBadge status={ticket.status} />
                                    {ticket.status === 'in_progress' && (
                                        <span className="text-sm text-zinc-500 dark:text-zinc-400">
                                            {stageLabel(ticket.stage)}
                                        </span>
                                    )}
                                    {ticket.agent && <Badge tone="info">{ticket.agent}</Badge>}
                                </div>
                                <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-zinc-500 dark:text-zinc-400">
                                    <span>Correções: {ticket.corrections}</span>
                                    {ticket.findings > 0 && (
                                        <span>
                                            Achados: {ticket.findings}
                                            {ticket.blocking_findings > 0 &&
                                                ` (${ticket.blocking_findings} bloqueantes)`}
                                        </span>
                                    )}
                                    {ticket.change_url && <External href={ticket.change_url}>Pull request</External>}
                                    {ticket.url && <External href={ticket.url}>Tarefa</External>}
                                    {ticket.temporal_url && <External href={ticket.temporal_url}>Temporal</External>}
                                </div>
                                {ticket.test_summary && (
                                    <p className="text-xs text-zinc-600 dark:text-zinc-400">
                                        Testes: {ticket.test_summary}
                                    </p>
                                )}
                                {ticket.summary && ticket.status !== 'ready_for_review' && (
                                    <p className="text-sm whitespace-pre-wrap text-zinc-700 dark:text-zinc-300">
                                        {ticket.summary}
                                    </p>
                                )}
                            </li>
                        ))}
                    </ul>
                )}
            </Card>

            <div className="grid gap-6 lg:grid-cols-2">
                <Planned
                    title="Bloqueados no planejamento"
                    items={blocked}
                    report={report_available}
                    runId={run.run_id}
                />
                <Planned title="Aguardando dependências" items={waiting} report={report_available} runId={run.run_id} />
            </div>
        </DashboardLayout>
    );
}

function Planned({
    title,
    items,
    report,
    runId,
}: {
    title: string;
    items: PlannedCard[];
    report: boolean;
    runId: string;
}) {
    return (
        <Card title={title}>
            {!report ? (
                <Empty>Disponível no relatório, ao fim da rodada.</Empty>
            ) : items.length === 0 ? (
                <Empty>Nenhum.</Empty>
            ) : (
                <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                    {items.map((item) => (
                        <li key={item.task_id} className="flex flex-col gap-0.5 py-2 text-sm first:pt-0 last:pb-0">
                            <Link
                                href={`/runs/${runId}/tickets/${item.task_id}`}
                                className="font-medium hover:underline"
                            >
                                {item.display_id} {item.name}
                            </Link>
                            {item.reason && <span className="text-zinc-600 dark:text-zinc-400">{item.reason}</span>}
                        </li>
                    ))}
                </ul>
            )}
        </Card>
    );
}
