<?php

namespace Xavizera\CloudDomains;

use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Contracts\Foundation\Application;
use Illuminate\Http\Client\Factory;
use Illuminate\Support\ServiceProvider;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Console\PruneCommand;
use Xavizera\CloudDomains\Console\StatusCommand;
use Xavizera\CloudDomains\Console\SyncCommand;

final class CloudDomainsServiceProvider extends ServiceProvider
{
    public function register(): void
    {
        $this->mergeConfigFrom(__DIR__.'/../config/cloud-domains.php', 'cloud-domains');

        $this->app->bind(CloudClient::class, fn (Application $app) => new CloudClient(
            $app->make(Factory::class),
            $app->make('config')->get('cloud-domains.token'),
        ));
    }

    public function boot(): void
    {
        if (! $this->app->runningInConsole()) {
            return;
        }

        $this->publishes([
            __DIR__.'/../config/cloud-domains.php' => config_path('cloud-domains.php'),
        ], 'cloud-domains-config');

        $migration = fn (string $name): array => [
            __DIR__.'/../database/migrations/'.$name => database_path('migrations/'.$name),
        ];
        $options = $migration('2026_12_24_000000_add_options_to_cloud_domains_table.php');

        // Listing the directory instead would publish the options twice for the whole provider.
        $this->publishesMigrations([
            ...$migration('2026_01_01_000000_create_cloud_domains_table.php'),
            ...$options,
        ], 'cloud-domains-migrations');

        // Publishing every migration again would create the first table twice.
        $this->publishesMigrations($options, 'cloud-domains-upgrade-0.4');

        $this->commands([SyncCommand::class, StatusCommand::class, PruneCommand::class]);

        $this->callAfterResolving(Schedule::class, function (Schedule $schedule) {
            $schedule->command(SyncCommand::class)->hourly()->withoutOverlapping(5);
        });
    }
}
