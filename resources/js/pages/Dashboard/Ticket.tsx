import { Link, usePoll } from '@inertiajs/react';

import { Badge } from '@/components/Badge';
import { Card, Empty, Stat } from '@/components/Card';
import { Findings } from '@/components/Findings';
import { StepStatusBadge, TicketStatusBadge } from '@/components/Status';
import { DashboardLayout, External } from '@/layouts/Dashboard';
import { elapsed, formatCost, formatNumber, formatTime, stageLabel, stepKindLabel } from '@/lib/format';
import type { ReviewFinding, TicketStatus, TicketStep } from '@/types/factory';

interface Props {
    run_id: string;
    live: boolean;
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
    branch: string | null;
    base_branch: string | null;
    started_at: number | null;
    finished_at: number | null;
    steps: TicketStep[];
    findings: ReviewFinding[];
    temporal_url: string | null;
}

export default function Ticket(props: Props) {
    const { run_id, task_id, display_id, name, live, steps } = props;
    usePoll(5000, {}, { autoStart: live });

    return (
        <DashboardLayout
            title={`${display_id} ${name}`}
            crumbs={[{ label: run_id, href: `/runs/${run_id}` }, { label: display_id }]}
        >
            <div className="flex flex-col gap-2">
                <div className="flex flex-wrap items-center gap-3">
                    <h1 className="text-lg font-semibold">
                        {display_id} {name}
                    </h1>
                    <TicketStatusBadge status={props.status} />
                    {live && (
                        <span className="text-sm text-zinc-500 dark:text-zinc-400">{stageLabel(props.stage)}</span>
                    )}
                    {props.agent && <Badge tone="info">{props.agent}</Badge>}
                </div>
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
                    {props.url && <External href={props.url}>Tarefa no tracker</External>}
                    {props.change_url && <External href={props.change_url}>Pull request</External>}
                    {props.change_url && props.status === 'ready_for_review' && (
                        <Link
                            href={`/runs/${run_id}/tickets/${task_id}/comments`}
                            className="font-medium text-sky-700 hover:underline dark:text-sky-400"
                        >
                            Resolver comentários da revisão
                        </Link>
                    )}
                    {props.temporal_url && <External href={props.temporal_url}>Workflow no Temporal</External>}
                    {props.branch && (
                        <span className="text-zinc-500 dark:text-zinc-400">
                            {props.branch}
                            {props.base_branch && ` sobre ${props.base_branch}`}
                        </span>
                    )}
                </div>
            </div>

            <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                <Stat label="Início" value={formatTime(props.started_at)} />
                <Stat label="Duração" value={elapsed(props.started_at, props.finished_at)} />
                <Stat label="Correções" value={props.corrections} />
                <Stat label="Etapas" value={steps.length} />
            </dl>

            {props.summary && props.status !== 'ready_for_review' && (
                <Card title="Motivo">
                    <p className="text-sm whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">{props.summary}</p>
                </Card>
            )}

            {props.test_summary && (
                <Card title="Quality gates">
                    <p className="text-sm text-zinc-700 dark:text-zinc-300">{props.test_summary}</p>
                </Card>
            )}

            <Card title="Achados da revisão">
                <Findings findings={props.findings} />
            </Card>

            <Card title="Etapas">
                {steps.length === 0 ? (
                    <Empty>Nenhuma etapa registrada ainda.</Empty>
                ) : (
                    <ol className="flex flex-col gap-4">
                        {steps.map((step) => (
                            <Step
                                key={step.index}
                                step={step}
                                href={`/runs/${run_id}/tickets/${task_id}/steps/${step.index}`}
                            />
                        ))}
                    </ol>
                )}
            </Card>
        </DashboardLayout>
    );
}

function Step({ step, href }: { step: TicketStep; href: string }) {
    const tokens = step.usage ? step.usage.input_tokens + step.usage.output_tokens : null;

    return (
        <li className="relative border-l-2 border-zinc-200 pl-4 dark:border-zinc-700">
            <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs text-zinc-400 tabular-nums">#{step.index}</span>
                <span className="font-medium">{stepKindLabel[step.kind]}</span>
                {step.profile && <Badge>{step.profile}</Badge>}
                <StepStatusBadge status={step.status} />
                <span className="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">
                    {formatTime(step.started_at)} · {elapsed(step.started_at, step.finished_at)}
                </span>
                {tokens !== null && (
                    <span className="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">
                        {formatNumber(tokens)} tokens · {formatCost(step.usage?.cost_usd)}
                    </span>
                )}
                {step.profile && (
                    <Link href={href} className="text-xs font-medium text-sky-700 hover:underline dark:text-sky-400">
                        {step.transcript ? 'Ver transcript' : 'Detalhes'}
                    </Link>
                )}
            </div>
            {step.summary && (
                <p className="mt-1 line-clamp-4 text-sm whitespace-pre-wrap text-zinc-700 dark:text-zinc-300">
                    {step.summary}
                </p>
            )}
            {step.findings.length > 0 && (
                <div className="mt-2">
                    <Findings findings={step.findings} />
                </div>
            )}
        </li>
    );
}
