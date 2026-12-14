import { Deferred, Link, useForm, usePoll } from '@inertiajs/react';
import { useEffect, useRef } from 'react';

import { Badge } from '@/components/Badge';
import { Card, Empty } from '@/components/Card';
import { RunStatusBadge, StepStatusBadge } from '@/components/Status';
import { DashboardLayout, External } from '@/layouts/Dashboard';
import { elapsed, formatTime, stageLabel, stepKindLabel } from '@/lib/format';
import type { CommentsRound, ReviewThread, ThreadListing, ThreadReply } from '@/types/factory';

interface Props {
    run_id: string;
    task_id: string;
    display_id: string;
    name: string;
    pr_url: string;
    branch: string | null;
    base_branch: string | null;
    live: boolean;
    round: CommentsRound | null;
    listing?: ThreadListing;
}

export default function Comments(props: Props) {
    const { run_id, task_id, display_id, name, live, round } = props;
    usePoll(5000, { only: ['round', 'live'] }, { autoStart: live });
    const base = `/runs/${run_id}/tickets/${task_id}`;

    return (
        <DashboardLayout
            title={`Comentários da PR ${display_id}`}
            crumbs={[
                { label: run_id, href: `/runs/${run_id}` },
                { label: display_id, href: base },
                { label: 'Comentários da revisão' },
            ]}
        >
            <div className="flex flex-col gap-2">
                <h1 className="text-lg font-semibold">
                    {display_id} {name}
                </h1>
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
                    <External href={props.pr_url}>Pull request</External>
                    {props.branch && (
                        <span className="text-zinc-500 dark:text-zinc-400">
                            {props.branch}
                            {props.base_branch && ` sobre ${props.base_branch}`}
                        </span>
                    )}
                </div>
            </div>

            <Deferred
                data="listing"
                fallback={
                    <Card title="Threads abertas">
                        <Empty>Buscando as threads de revisão da pull request…</Empty>
                    </Card>
                }
            >
                {props.listing && <Picker listing={props.listing} action={`${base}/comments`} busy={live} />}
            </Deferred>

            {round && <Round round={round} stepsHref={`${base}/comments/steps`} />}
        </DashboardLayout>
    );
}

function Picker({ listing, action, busy }: { listing: ThreadListing; action: string; busy: boolean }) {
    const form = useForm<{ threads: string[]; all: boolean }>({ threads: [], all: false });
    const selectAll = useRef<HTMLInputElement>(null);
    const ids = listing.threads.map((t) => t.id);
    const selected = form.data.threads;
    const allSelected = ids.length > 0 && ids.every((id) => selected.includes(id));
    const someSelected = selected.length > 0 && !allSelected;

    useEffect(() => {
        if (selectAll.current) {
            selectAll.current.indeterminate = someSelected;
        }
    }, [someSelected]);

    if (listing.error) {
        return (
            <Card title="Threads abertas">
                <p className="text-sm text-rose-700 dark:text-rose-400">
                    Não foi possível ler as threads da pull request: {listing.error}
                </p>
            </Card>
        );
    }

    const toggle = (id: string) =>
        form.setData('threads', selected.includes(id) ? selected.filter((t) => t !== id) : [...selected, id]);
    const toggleAll = () => form.setData('threads', allSelected ? [] : ids);
    const start = () => {
        form.transform((data) => ({ ...data, all: allSelected }));
        form.post(action, { preserveScroll: true, onSuccess: () => form.reset() });
    };

    return (
        <Card
            title={`Threads abertas (${listing.threads.length})`}
            aside={
                <button
                    type="button"
                    onClick={start}
                    disabled={selected.length === 0 || form.processing || busy}
                    className="rounded-md bg-zinc-900 px-3 py-1.5 text-sm font-medium text-white shadow-sm hover:bg-zinc-700 disabled:cursor-not-allowed disabled:opacity-40 dark:bg-zinc-100 dark:text-zinc-900 dark:hover:bg-zinc-300"
                >
                    {form.processing
                        ? 'Iniciando…'
                        : busy
                          ? 'Rodada em andamento'
                          : selected.length > 0
                            ? `Resolver selecionados (${selected.length})`
                            : 'Resolver selecionados'}
                </button>
            }
        >
            {form.errors.threads && (
                <p className="mb-3 rounded-md bg-rose-50 px-3 py-2 text-sm text-rose-700 ring-1 ring-rose-200 dark:bg-rose-950 dark:text-rose-300 dark:ring-rose-900">
                    {form.errors.threads}
                </p>
            )}

            {listing.threads.length === 0 ? (
                <Empty>Nenhuma thread de revisão aberta nesta pull request.</Empty>
            ) : (
                <>
                    <label className="mb-2 flex items-center gap-2 border-b border-zinc-100 pb-2 text-sm font-medium dark:border-zinc-800">
                        <input ref={selectAll} type="checkbox" checked={allSelected} onChange={toggleAll} />
                        Selecionar todos
                    </label>
                    <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                        {listing.threads.map((thread) => (
                            <Thread
                                key={thread.id}
                                thread={thread}
                                checked={selected.includes(thread.id)}
                                onToggle={() => toggle(thread.id)}
                            />
                        ))}
                    </ul>
                </>
            )}
        </Card>
    );
}

function location(thread: ReviewThread): string {
    if (!thread.path) {
        return 'comentário geral';
    }
    return thread.line !== null ? `${thread.path}:${thread.line}` : thread.path;
}

function Thread({ thread, checked, onToggle }: { thread: ReviewThread; checked: boolean; onToggle: () => void }) {
    return (
        <li className={`flex gap-3 py-3 ${checked ? 'bg-sky-50/60 dark:bg-sky-950/40' : ''}`}>
            <input type="checkbox" checked={checked} onChange={onToggle} className="mt-1" />
            <div className="flex min-w-0 flex-col gap-2 text-sm">
                <div className="flex flex-wrap items-center gap-2">
                    <code className="text-xs text-zinc-500 dark:text-zinc-400">{location(thread)}</code>
                    {thread.outdated && <Badge tone="warning">desatualizada</Badge>}
                </div>
                {thread.comments.map((comment, index) => (
                    <div key={index} className="flex flex-col gap-0.5">
                        <span className="text-xs font-medium text-zinc-600 dark:text-zinc-400">
                            {comment.url ? <External href={comment.url}>{comment.author}</External> : comment.author}
                        </span>
                        <p className="whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">{comment.body}</p>
                    </div>
                ))}
            </div>
        </li>
    );
}

function Round({ round, stepsHref }: { round: CommentsRound; stepsHref: string }) {
    return (
        <Card
            title="Última rodada de comentários"
            aside={
                <div className="flex items-center gap-2 text-sm">
                    <RunStatusBadge status={round.status} />
                    {round.temporal_url && <External href={round.temporal_url}>Temporal</External>}
                </div>
            }
        >
            <div className="flex flex-col gap-4 text-sm">
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-zinc-500 dark:text-zinc-400">
                    <span>Início: {formatTime(round.started_at)}</span>
                    <span>Duração: {elapsed(round.started_at, round.finished_at)}</span>
                    {round.live && round.stage && (
                        <span>
                            {stageLabel(round.stage)}
                            {round.agent && ` · ${round.agent}`}
                        </span>
                    )}
                    {round.commit && <span>Commit {round.commit.slice(0, 12)}</span>}
                </div>
                {round.summary && (
                    <p className="whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">{round.summary}</p>
                )}
                {round.test_summary && <p className="text-zinc-600 dark:text-zinc-400">Testes: {round.test_summary}</p>}

                {round.replies.length > 0 && (
                    <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                        {round.replies.map((reply) => (
                            <Reply key={reply.thread_id} reply={reply} />
                        ))}
                    </ul>
                )}

                {round.steps.length > 0 && (
                    <ol className="flex flex-col gap-2">
                        {round.steps.map((step) => (
                            <li key={step.index} className="flex flex-wrap items-center gap-2">
                                <span className="text-xs text-zinc-400 tabular-nums">#{step.index}</span>
                                <span className="font-medium">{stepKindLabel[step.kind]}</span>
                                {step.profile && <Badge>{step.profile}</Badge>}
                                <StepStatusBadge status={step.status} />
                                {step.profile && (
                                    <Link
                                        href={`${stepsHref}/${step.index}`}
                                        className="text-xs font-medium text-sky-700 hover:underline dark:text-sky-400"
                                    >
                                        {step.transcript ? 'Ver transcript' : 'Detalhes'}
                                    </Link>
                                )}
                                {step.summary && (
                                    <span className="w-full line-clamp-2 text-zinc-600 dark:text-zinc-400">
                                        {step.summary}
                                    </span>
                                )}
                            </li>
                        ))}
                    </ol>
                )}
            </div>
        </Card>
    );
}

function Reply({ reply }: { reply: ThreadReply }) {
    return (
        <li className="flex flex-col gap-1 py-2 sm:flex-row sm:gap-3">
            <div className="shrink-0">
                {reply.action === 'fixed' ? (
                    <Badge tone="success">Corrigido e resolvido</Badge>
                ) : (
                    <Badge tone="warning">Respondido, aberto</Badge>
                )}
            </div>
            <p className="min-w-0 whitespace-pre-wrap text-zinc-800 dark:text-zinc-200">{reply.reply}</p>
        </li>
    );
}
