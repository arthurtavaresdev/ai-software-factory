import { usePoll } from '@inertiajs/react';
import { useState } from 'react';

import { Badge } from '@/components/Badge';
import { Card, Empty } from '@/components/Card';
import { Findings } from '@/components/Findings';
import { StepStatusBadge } from '@/components/Status';
import { DashboardLayout } from '@/layouts/Dashboard';
import { elapsed, formatCost, formatNumber, formatTime, stepKindLabel } from '@/lib/format';
import type { EntryKind, TicketStep, TranscriptEntry } from '@/types/factory';

interface Props {
    run_id: string;
    task_id: string;
    comments: boolean;
    display_id: string;
    name: string;
    step: TicketStep;
    provider: string;
    live: boolean;
    available: boolean;
    truncated: boolean;
    entries: TranscriptEntry[];
    prompt: string | null;
    stderr: string | null;
}

const kindLabel: Record<EntryKind, string> = {
    text: 'Mensagem',
    thinking: 'Pensamento',
    tool_call: 'Ferramenta',
    tool_result: 'Resultado',
    command: 'Comando',
    error: 'Erro',
    system: 'Sistema',
};

const kindStyle: Record<EntryKind, string> = {
    text: 'ring-zinc-200 dark:ring-zinc-800',
    thinking: 'ring-violet-200 bg-violet-50/50 dark:ring-violet-900 dark:bg-violet-950/30',
    tool_call: 'ring-sky-200 dark:ring-sky-900',
    tool_result: 'ring-zinc-200 bg-zinc-50 dark:ring-zinc-800 dark:bg-zinc-950',
    command: 'ring-sky-200 dark:ring-sky-900',
    error: 'ring-rose-200 bg-rose-50 dark:ring-rose-900 dark:bg-rose-950/40',
    system: 'ring-zinc-200 dark:ring-zinc-800',
};

const collapsedByDefault: EntryKind[] = ['thinking', 'tool_result', 'system'];

export default function Transcript(props: Props) {
    const { run_id, task_id, display_id, step, entries, live } = props;
    usePoll(3000, {}, { autoStart: live });

    return (
        <DashboardLayout
            title={`${stepKindLabel[step.kind]} · ${display_id}`}
            crumbs={[
                { label: run_id, href: `/runs/${run_id}` },
                { label: display_id, href: `/runs/${run_id}/tickets/${task_id}` },
                ...(props.comments
                    ? [{ label: 'Comentários da revisão', href: `/runs/${run_id}/tickets/${task_id}/comments` }]
                    : []),
                { label: `#${step.index} ${stepKindLabel[step.kind]}` },
            ]}
        >
            <div className="flex flex-wrap items-center gap-3">
                <h1 className="text-lg font-semibold">
                    {stepKindLabel[step.kind]} · {display_id} {props.name}
                </h1>
                {step.profile && <Badge>{step.profile}</Badge>}
                {props.provider && <Badge>{props.provider}</Badge>}
                <StepStatusBadge status={step.status} />
            </div>
            <p className="text-sm text-zinc-500 tabular-nums dark:text-zinc-400">
                {formatTime(step.started_at)} · {elapsed(step.started_at, step.finished_at)}
                {step.usage &&
                    ` · ${formatNumber(step.usage.input_tokens)} tokens de entrada, ${formatNumber(step.usage.output_tokens)} de saída, ${formatNumber(step.usage.cache_read_tokens)} do cache · ${step.usage.turns} turnos · ${formatCost(step.usage.cost_usd)}`}
            </p>

            {step.summary && (
                <Card title="Resultado">
                    <p className="text-sm whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">{step.summary}</p>
                    {step.findings.length > 0 && (
                        <div className="mt-3">
                            <Findings findings={step.findings} />
                        </div>
                    )}
                </Card>
            )}

            {props.prompt && (
                <details className="rounded-xl bg-white px-5 py-3 shadow-sm ring-1 ring-zinc-200 dark:bg-zinc-900 dark:ring-zinc-800">
                    <summary className="cursor-pointer text-sm font-semibold">Prompt enviado</summary>
                    <pre className="mt-3 max-h-[32rem] overflow-auto text-xs whitespace-pre-wrap text-zinc-700 dark:text-zinc-300">
                        {props.prompt}
                    </pre>
                </details>
            )}

            <Card
                title="Transcript"
                aside={live && <span className="text-xs text-sky-700 dark:text-sky-400">atualizando ao vivo</span>}
            >
                {!props.available ? (
                    <Empty>
                        {step.transcript
                            ? 'O arquivo do transcript não foi encontrado.'
                            : 'Esta etapa não registrou transcript.'}
                    </Empty>
                ) : entries.length === 0 ? (
                    <Empty>{live ? 'O agente ainda não escreveu nada.' : 'O transcript está vazio.'}</Empty>
                ) : (
                    <ol className="flex flex-col gap-3">
                        {entries.map((entry, index) => (
                            <Entry key={index} entry={entry} />
                        ))}
                    </ol>
                )}
                {props.truncated && (
                    <p className="mt-3 text-xs text-amber-700 dark:text-amber-400">
                        O transcript é grande demais e foi cortado. O arquivo completo está em {step.transcript}.
                    </p>
                )}
            </Card>

            {props.stderr && (
                <details className="rounded-xl bg-white px-5 py-3 shadow-sm ring-1 ring-zinc-200 dark:bg-zinc-900 dark:ring-zinc-800">
                    <summary className="cursor-pointer text-sm font-semibold">Saída de erro (stderr)</summary>
                    <pre className="mt-3 max-h-[32rem] overflow-auto text-xs whitespace-pre-wrap text-zinc-700 dark:text-zinc-300">
                        {props.stderr}
                    </pre>
                </details>
            )}
        </DashboardLayout>
    );
}

function Entry({ entry }: { entry: TranscriptEntry }) {
    const [open, setOpen] = useState(!collapsedByDefault.includes(entry.kind));

    return (
        <li className={`rounded-lg px-4 py-2 ring-1 ${kindStyle[entry.kind]}`}>
            <button
                type="button"
                onClick={() => setOpen(!open)}
                className="flex w-full items-center gap-2 text-left text-xs text-zinc-500 dark:text-zinc-400"
            >
                <span aria-hidden>{open ? '▾' : '▸'}</span>
                <span className="font-semibold text-zinc-700 dark:text-zinc-300">{kindLabel[entry.kind]}</span>
                {entry.title && <code className="truncate">{entry.title}</code>}
            </button>
            {open && entry.body && (
                <pre className="mt-2 max-h-[40rem] overflow-auto text-xs leading-relaxed whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">
                    {entry.body}
                </pre>
            )}
        </li>
    );
}
