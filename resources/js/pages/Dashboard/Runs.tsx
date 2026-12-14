import { Link, usePoll } from '@inertiajs/react';

import { Badge } from '@/components/Badge';
import { Card, Empty } from '@/components/Card';
import { RunStatusBadge } from '@/components/Status';
import { DashboardLayout, External } from '@/layouts/Dashboard';
import { elapsed, formatCost, formatDuration, formatNumber, formatTime, stageLabel } from '@/lib/format';
import type { ActiveWork, ProfileUsage, PullRequestCard, RunSummary } from '@/types/factory';

interface Props {
    temporal_available: boolean;
    runs: RunSummary[];
    active: ActiveWork[];
    usage: ProfileUsage[];
    pull_requests: PullRequestCard[];
}

export default function Runs({ temporal_available, runs, active, usage, pull_requests }: Props) {
    usePoll(5000);

    return (
        <DashboardLayout title="Rodadas">
            {!temporal_available && (
                <div className="rounded-lg bg-amber-50 px-4 py-3 text-sm text-amber-900 ring-1 ring-amber-200 dark:bg-amber-950 dark:text-amber-200 dark:ring-amber-900">
                    O Temporal não respondeu. O painel mostra só as rodadas encerradas, lidas dos relatórios em disco.
                </div>
            )}

            <Card title="Trabalhando agora">
                {active.length === 0 ? (
                    <Empty>Nenhum agente trabalhando agora.</Empty>
                ) : (
                    <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                        {active.map((work) => (
                            <li
                                key={`${work.run_id}-${work.task_id}`}
                                className="flex flex-wrap items-center gap-3 py-2"
                            >
                                <Link
                                    href={`/runs/${work.run_id}/tickets/${work.task_id}`}
                                    className="font-medium hover:underline"
                                >
                                    {work.display_id} {work.name}
                                </Link>
                                <span className="text-sm text-zinc-500 dark:text-zinc-400">
                                    {stageLabel(work.stage)}
                                </span>
                                {work.agent && <Badge tone="info">{work.agent}</Badge>}
                                {work.since && (
                                    <span className="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">
                                        há {elapsed(work.since, null)}
                                    </span>
                                )}
                                {work.temporal_url && (
                                    <span className="text-sm">
                                        <External href={work.temporal_url}>Temporal</External>
                                    </span>
                                )}
                            </li>
                        ))}
                    </ul>
                )}
            </Card>

            <Card title="Rodadas">
                {runs.length === 0 ? (
                    <Empty>
                        Nenhuma rodada ainda. Escolha tarefas em{' '}
                        <Link href="/tasks" className="underline">
                            Minhas tarefas
                        </Link>{' '}
                        ou use <code>laravel factory:run --task &lt;link&gt;</code>.
                    </Empty>
                ) : (
                    <div className="-mx-5 overflow-x-auto">
                        <table className="w-full text-sm">
                            <thead className="text-left text-xs text-zinc-500 dark:text-zinc-400">
                                <tr>
                                    <th className="px-5 py-2 font-medium">Rodada</th>
                                    <th className="px-5 py-2 font-medium">Status</th>
                                    <th className="px-5 py-2 font-medium">Etapa</th>
                                    <th className="px-5 py-2 font-medium">Início</th>
                                    <th className="px-5 py-2 font-medium">Duração</th>
                                    <th className="px-5 py-2 font-medium">Tickets</th>
                                    <th className="px-5 py-2 font-medium">Temporal</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
                                {runs.map((run) => (
                                    <tr key={run.run_id}>
                                        <td className="px-5 py-2">
                                            <Link href={`/runs/${run.run_id}`} className="font-medium hover:underline">
                                                {run.run_id}
                                            </Link>
                                        </td>
                                        <td className="px-5 py-2">
                                            <RunStatusBadge status={run.status} />
                                        </td>
                                        <td className="px-5 py-2 text-zinc-600 dark:text-zinc-400">
                                            {stageLabel(run.stage)}
                                        </td>
                                        <td className="px-5 py-2 text-zinc-600 tabular-nums dark:text-zinc-400">
                                            {formatTime(run.started_at)}
                                        </td>
                                        <td className="px-5 py-2 text-zinc-600 tabular-nums dark:text-zinc-400">
                                            {elapsed(run.started_at, run.finished_at)}
                                        </td>
                                        <td className="px-5 py-2">
                                            <div className="flex flex-wrap gap-1">
                                                {run.counts.ready_for_review > 0 && (
                                                    <Badge tone="success">
                                                        {run.counts.ready_for_review} em revisão
                                                    </Badge>
                                                )}
                                                {run.counts.in_progress > 0 && (
                                                    <Badge tone="info">{run.counts.in_progress} em andamento</Badge>
                                                )}
                                                {run.counts.pending > 0 && <Badge>{run.counts.pending} na fila</Badge>}
                                                {run.counts.blocked > 0 && (
                                                    <Badge tone="warning">{run.counts.blocked} bloqueados</Badge>
                                                )}
                                                {run.counts.failed > 0 && (
                                                    <Badge tone="danger">{run.counts.failed} falharam</Badge>
                                                )}
                                                {run.counts.waiting > 0 && (
                                                    <Badge>{run.counts.waiting} aguardando</Badge>
                                                )}
                                            </div>
                                        </td>
                                        <td className="px-5 py-2">
                                            {run.temporal_url ? (
                                                <External href={run.temporal_url}>Abrir</External>
                                            ) : (
                                                <span className="text-zinc-400">-</span>
                                            )}
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                )}
            </Card>

            <div className="grid gap-6 lg:grid-cols-2">
                <Card title="Uso dos perfis">
                    {usage.length === 0 ? (
                        <Empty>Nenhuma execução de agente registrada.</Empty>
                    ) : (
                        <div className="-mx-5 overflow-x-auto">
                            <table className="w-full text-sm">
                                <thead className="text-left text-xs text-zinc-500 dark:text-zinc-400">
                                    <tr>
                                        <th className="px-5 py-2 font-medium">Perfil</th>
                                        <th className="px-5 py-2 text-right font-medium">Execuções</th>
                                        <th className="px-5 py-2 text-right font-medium">Limites</th>
                                        <th className="px-5 py-2 text-right font-medium">Tokens</th>
                                        <th className="px-5 py-2 text-right font-medium">Custo</th>
                                        <th className="px-5 py-2 text-right font-medium">Tempo</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-zinc-100 tabular-nums dark:divide-zinc-800">
                                    {usage.map((profile) => (
                                        <tr key={profile.profile}>
                                            <td className="px-5 py-2">
                                                <div className="flex items-center gap-2">
                                                    <span className="font-medium">{profile.profile}</span>
                                                    {profile.cooldown_until && (
                                                        <Badge tone="warning">
                                                            em cooldown até {formatTime(profile.cooldown_until)}
                                                        </Badge>
                                                    )}
                                                </div>
                                            </td>
                                            <td className="px-5 py-2 text-right">
                                                {profile.runs}
                                                {profile.failed > 0 && (
                                                    <span className="text-rose-600 dark:text-rose-400">
                                                        {' '}
                                                        ({profile.failed} falhas)
                                                    </span>
                                                )}
                                            </td>
                                            <td className="px-5 py-2 text-right">{profile.rate_limited}</td>
                                            <td className="px-5 py-2 text-right">
                                                {formatNumber(profile.input_tokens + profile.output_tokens)}
                                            </td>
                                            <td className="px-5 py-2 text-right">{formatCost(profile.cost_usd)}</td>
                                            <td className="px-5 py-2 text-right">
                                                {formatDuration(profile.duration_ms / 1000)}
                                            </td>
                                        </tr>
                                    ))}
                                </tbody>
                            </table>
                        </div>
                    )}
                </Card>

                <Card title="PRs abertas pela fábrica">
                    {pull_requests.length === 0 ? (
                        <Empty>Nenhuma PR aguardando revisão.</Empty>
                    ) : (
                        <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
                            {pull_requests.map((pr) => (
                                <li key={`${pr.run_id}-${pr.task_id}`} className="flex flex-col gap-0.5 py-2 text-sm">
                                    <div className="flex flex-wrap items-center gap-2">
                                        <External href={pr.url}>
                                            {pr.display_id} {pr.name}
                                        </External>
                                        <Link
                                            href={`/runs/${pr.run_id}/tickets/${pr.task_id}/comments`}
                                            className="text-xs font-medium text-sky-700 hover:underline dark:text-sky-400"
                                        >
                                            Comentários
                                        </Link>
                                    </div>
                                    <span className="text-xs text-zinc-500 dark:text-zinc-400">
                                        {pr.branch ?? '—'}
                                        {pr.base_branch && ` sobre ${pr.base_branch}`} ·{' '}
                                        <Link href={`/runs/${pr.run_id}`} className="hover:underline">
                                            {pr.run_id}
                                        </Link>
                                    </span>
                                </li>
                            ))}
                        </ul>
                    )}
                </Card>
            </div>
        </DashboardLayout>
    );
}
