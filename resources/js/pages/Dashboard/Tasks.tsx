import { Deferred, Link, useForm } from '@inertiajs/react';
import { Fragment, useMemo, useState } from 'react';

import { Badge, type Tone } from '@/components/Badge';
import { Card, Empty } from '@/components/Card';
import { DashboardLayout, External } from '@/layouts/Dashboard';
import { formatTime, ticketStatusLabel } from '@/lib/format';
import type { OpenTask, TaskListing, TaskRun } from '@/types/factory';

interface Props {
    repositories: string[];
    tracker: string;
    listing?: TaskListing;
}

export default function Tasks({ repositories, tracker, listing }: Props) {
    return (
        <DashboardLayout title="Minhas tarefas da sprint" crumbs={[{ label: 'Minhas tarefas da sprint' }]}>
            {tracker !== 'clickup' && (
                <div className="rounded-lg bg-amber-50 px-4 py-3 text-sm text-amber-900 ring-1 ring-amber-200 dark:bg-amber-950 dark:text-amber-200 dark:ring-amber-900">
                    O worker está com <code>FACTORY_TRACKER={tracker}</code>. As tarefas vêm do ClickUp, mas a rodada
                    vai usar o tracker configurado.
                </div>
            )}

            <Deferred
                data="listing"
                fallback={
                    <Card title="Tarefas abertas">
                        <Empty>Buscando suas tarefas na sprint vigente de cada squad…</Empty>
                    </Card>
                }
            >
                {listing && <Picker listing={listing} repositories={repositories} />}
            </Deferred>
        </DashboardLayout>
    );
}

function matches(task: OpenTask, term: string): boolean {
    return (
        task.name.toLowerCase().includes(term) ||
        task.display_id.toLowerCase().includes(term) ||
        (task.squad ?? '').toLowerCase().includes(term)
    );
}

function Picker({ listing, repositories }: { listing: TaskListing; repositories: string[] }) {
    const [filter, setFilter] = useState('');
    const [onlyReady, setOnlyReady] = useState(false);
    const [expanded, setExpanded] = useState<string[]>([]);
    const form = useForm<{ tasks: string[]; stack: boolean }>({ tasks: [], stack: false });

    const visible = useMemo(() => {
        const term = filter.trim().toLowerCase();
        return listing.tasks.filter(
            (task) =>
                (!onlyReady || task.ready || task.subtasks.some((s) => s.ready)) &&
                (term === '' || matches(task, term) || task.subtasks.some((s) => matches(s, term))),
        );
    }, [listing.tasks, filter, onlyReady]);

    if (listing.error) {
        return (
            <Card title="Tarefas abertas">
                <p className="text-sm text-rose-700 dark:text-rose-400">
                    Não foi possível buscar as tarefas no ClickUp: {listing.error}
                </p>
            </Card>
        );
    }

    const selected = form.data.tasks;
    const toggleParent = (task: OpenTask) => {
        const children = task.subtasks.map((s) => s.id);
        form.setData(
            'tasks',
            selected.includes(task.id)
                ? selected.filter((id) => id !== task.id)
                : [...selected.filter((id) => !children.includes(id)), task.id],
        );
    };
    const toggleSubtask = (id: string) =>
        form.setData('tasks', selected.includes(id) ? selected.filter((t) => t !== id) : [...selected, id]);
    const toggleExpanded = (id: string) =>
        setExpanded((current) => (current.includes(id) ? current.filter((e) => e !== id) : [...current, id]));
    const start = () => form.post('/runs', { preserveScroll: true });
    const byId = new Map(listing.tasks.flatMap((t) => [t, ...t.subtasks]).map((t) => [t.id, t]));
    const runnable = (task: OpenTask): boolean =>
        task.subtasks.length > 0 ? task.subtasks.some((s) => !s.done && s.ready) : task.ready;
    const idle = selected
        .map((id) => byId.get(id))
        .filter((task): task is OpenTask => task !== undefined && !runnable(task));

    return (
        <Card
            title={`Minhas tarefas abertas na sprint vigente (${listing.tasks.length})`}
            aside={
                <div className="flex items-center gap-3 text-sm">
                    <label className="flex items-center gap-1.5 text-zinc-600 dark:text-zinc-400">
                        <input
                            type="checkbox"
                            checked={form.data.stack}
                            onChange={(e) => form.setData('stack', e.target.checked)}
                        />
                        Em pilha
                    </label>
                    <button
                        type="button"
                        onClick={start}
                        disabled={selected.length === 0 || form.processing}
                        className="rounded-md bg-zinc-900 px-3 py-1.5 font-medium text-white shadow-sm hover:bg-zinc-700 disabled:cursor-not-allowed disabled:opacity-40 dark:bg-zinc-100 dark:text-zinc-900 dark:hover:bg-zinc-300"
                    >
                        {form.processing
                            ? 'Iniciando…'
                            : selected.length > 0
                              ? `Iniciar trabalho (${selected.length})`
                              : 'Iniciar trabalho'}
                    </button>
                </div>
            }
        >
            {form.errors.tasks && (
                <p className="mb-3 rounded-md bg-rose-50 px-3 py-2 text-sm text-rose-700 ring-1 ring-rose-200 dark:bg-rose-950 dark:text-rose-300 dark:ring-rose-900">
                    {form.errors.tasks}
                </p>
            )}

            {idle.length > 0 && (
                <p className="mb-3 rounded-md bg-amber-50 px-3 py-2 text-sm text-amber-900 ring-1 ring-amber-200 dark:bg-amber-950 dark:text-amber-200 dark:ring-amber-900">
                    {idle.map((t) => t.display_id).join(', ')} {idle.length === 1 ? 'não tem' : 'não têm'} nada em{' '}
                    <em>ready for development</em>: a fábrica vai pular{' '}
                    {idle.length === 1 ? 'essa seleção' : 'essas seleções'} sem rodar agentes.
                </p>
            )}

            <div className="mb-3 flex flex-wrap items-center gap-3">
                <input
                    type="search"
                    value={filter}
                    onChange={(e) => setFilter(e.target.value)}
                    placeholder="Filtrar por nome, ID ou squad"
                    className="w-72 rounded-md border border-zinc-300 bg-white px-3 py-1.5 text-sm dark:border-zinc-700 dark:bg-zinc-900"
                />
                <label className="flex items-center gap-1.5 text-sm text-zinc-600 dark:text-zinc-400">
                    <input type="checkbox" checked={onlyReady} onChange={(e) => setOnlyReady(e.target.checked)} />
                    Só as prontas para desenvolvimento
                </label>
                <span className="text-xs text-zinc-500 dark:text-zinc-400">
                    Marcar a tarefa roda ela e todas as subtarefas. Marque só uma subtarefa para rodar apenas ela.
                </span>
            </div>

            {visible.length === 0 ? (
                <Empty>
                    Nenhuma tarefa aberta atribuída a você na sprint vigente
                    {filter || onlyReady ? ' com esse filtro' : ''}.
                </Empty>
            ) : (
                <div className="-mx-5 overflow-x-auto">
                    <table className="w-full text-sm">
                        <thead className="text-left text-xs text-zinc-500 dark:text-zinc-400">
                            <tr>
                                <th className="w-8 px-5 py-2" />
                                <th className="px-5 py-2 font-medium">Tarefa</th>
                                <th className="px-5 py-2 font-medium">Status</th>
                                <th className="px-5 py-2 font-medium">Squad</th>
                                <th className="px-5 py-2 font-medium">Sprint</th>
                                <th className="px-5 py-2 font-medium">Repositório</th>
                                <th className="px-5 py-2 font-medium">Rodadas</th>
                                <th className="px-5 py-2 font-medium">Atualizada</th>
                            </tr>
                        </thead>
                        <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
                            {visible.map((task) => {
                                const parentChecked = selected.includes(task.id);
                                const isOpen = expanded.includes(task.id);
                                const pending = task.subtasks.filter((s) => !s.done).length;
                                return (
                                    <Fragment key={task.id}>
                                        <Row
                                            task={task}
                                            checked={parentChecked}
                                            onToggle={() => toggleParent(task)}
                                            repositories={repositories}
                                            toggle={
                                                task.subtasks.length > 0 && (
                                                    <button
                                                        type="button"
                                                        onClick={() => toggleExpanded(task.id)}
                                                        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-xs text-zinc-600 ring-1 ring-zinc-200 hover:bg-zinc-100 dark:text-zinc-400 dark:ring-zinc-700 dark:hover:bg-zinc-800"
                                                        aria-expanded={isOpen}
                                                    >
                                                        <span aria-hidden>{isOpen ? '▾' : '▸'}</span>
                                                        {task.subtasks.length} subtarefas
                                                        {pending < task.subtasks.length && ` (${pending} pendentes)`}
                                                    </button>
                                                )
                                            }
                                        />
                                        {isOpen &&
                                            task.subtasks.map((subtask) => (
                                                <Row
                                                    key={subtask.id}
                                                    task={subtask}
                                                    nested
                                                    checked={parentChecked || selected.includes(subtask.id)}
                                                    disabled={parentChecked || subtask.done}
                                                    note={
                                                        parentChecked
                                                            ? 'incluída pela tarefa'
                                                            : subtask.done
                                                              ? 'concluída'
                                                              : undefined
                                                    }
                                                    onToggle={() => toggleSubtask(subtask.id)}
                                                    repositories={repositories}
                                                />
                                            ))}
                                    </Fragment>
                                );
                            })}
                        </tbody>
                    </table>
                </div>
            )}
        </Card>
    );
}

function Row({
    task,
    checked,
    onToggle,
    repositories,
    nested = false,
    disabled = false,
    note,
    toggle,
}: {
    task: OpenTask;
    checked: boolean;
    onToggle: () => void;
    repositories: string[];
    nested?: boolean;
    disabled?: boolean;
    note?: string;
    toggle?: React.ReactNode;
}) {
    const known = task.repository === null || repositories.includes(task.repository);

    return (
        <tr
            className={[
                checked ? 'bg-sky-50/60 dark:bg-sky-950/40' : nested ? 'bg-zinc-50/60 dark:bg-zinc-900/60' : '',
                task.done ? 'opacity-60' : '',
            ].join(' ')}
        >
            <td className={nested ? 'py-2 pr-5 pl-10' : 'px-5 py-2'}>
                <input
                    type="checkbox"
                    checked={checked}
                    disabled={disabled}
                    onChange={onToggle}
                    aria-label={`Selecionar ${task.name}`}
                />
            </td>
            <td className={nested ? 'py-2 pr-5 pl-10' : 'px-5 py-2'}>
                <div className="flex flex-wrap items-center gap-2">
                    {nested && (
                        <span className="text-zinc-400" aria-hidden>
                            ↳
                        </span>
                    )}
                    <span className="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">{task.display_id}</span>
                    <External href={task.url}>{task.name}</External>
                    {!nested && task.parent_id && <Badge>subtarefa</Badge>}
                    {task.pull_request && (
                        <>
                            <External href={task.pull_request.url}>
                                <Badge tone="success">PR aberta</Badge>
                            </External>
                            <Link
                                href={task.pull_request.comments_url}
                                className="text-xs font-medium text-sky-700 hover:underline dark:text-sky-400"
                            >
                                Comentários
                            </Link>
                        </>
                    )}
                    {note && <span className="text-xs text-zinc-500 dark:text-zinc-400">({note})</span>}
                    {toggle}
                </div>
            </td>
            <td className="px-5 py-2">
                <span className="inline-flex items-center gap-1.5">
                    <span
                        className="size-2 rounded-full"
                        style={{ backgroundColor: task.status_color ?? '#a1a1aa' }}
                        aria-hidden
                    />
                    <span className={task.ready ? 'font-medium' : 'text-zinc-600 dark:text-zinc-400'}>
                        {task.status}
                    </span>
                </span>
            </td>
            <td className="px-5 py-2 text-zinc-600 dark:text-zinc-400">{nested ? '' : (task.squad ?? '—')}</td>
            <td className="px-5 py-2 text-zinc-600 dark:text-zinc-400">{nested ? '' : (task.list ?? '—')}</td>
            <td className="px-5 py-2">
                {task.repository ? (
                    <Badge tone={known ? 'info' : 'danger'}>{task.repository}</Badge>
                ) : (
                    <span className="text-xs text-zinc-500 dark:text-zinc-400">
                        {repositories[0] ? `padrão (${repositories[0]})` : '—'}
                    </span>
                )}
            </td>
            <td className="px-5 py-2">
                <Runs runs={task.runs} />
            </td>
            <td className="px-5 py-2 text-zinc-600 tabular-nums dark:text-zinc-400">{formatTime(task.updated_at)}</td>
        </tr>
    );
}

const runTones: Record<TaskRun['status'], Tone> = {
    pending: 'neutral',
    in_progress: 'info',
    ready_for_review: 'success',
    blocked: 'warning',
    failed: 'danger',
    waiting: 'neutral',
    planning_blocked: 'warning',
};

const runLabels: Record<TaskRun['status'], string> = {
    ...ticketStatusLabel,
    waiting: 'Aguardando dependências',
    planning_blocked: 'Bloqueada no planejamento',
};

const SHOWN_RUNS = 3;

function Runs({ runs }: { runs: TaskRun[] }) {
    if (runs.length === 0) {
        return <span className="text-xs text-zinc-500 dark:text-zinc-400">nenhuma</span>;
    }
    return (
        <div className="flex flex-col gap-1">
            {runs.slice(0, SHOWN_RUNS).map((run) => (
                <Link
                    key={run.run_id}
                    href={run.href}
                    title={`${run.run_id} · ${formatTime(run.started_at)}`}
                    className="inline-flex items-center gap-1.5 text-xs whitespace-nowrap hover:underline"
                >
                    <Badge tone={runTones[run.status] ?? 'neutral'}>{runLabels[run.status] ?? run.status}</Badge>
                    <span className="text-zinc-500 tabular-nums dark:text-zinc-400">{run.run_id}</span>
                </Link>
            ))}
            {runs.length > SHOWN_RUNS && (
                <span className="text-xs text-zinc-500 dark:text-zinc-400">+{runs.length - SHOWN_RUNS} anteriores</span>
            )}
        </div>
    );
}
