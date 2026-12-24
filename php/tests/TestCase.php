<?php

namespace Xavizera\CloudDomains\Tests;

use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Carbon;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Schema;
use Orchestra\Testbench\TestCase as Orchestra;
use Xavizera\CloudDomains\CloudDomainsServiceProvider;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\WwwRedirect;
use Xavizera\CloudDomains\Tests\Fixtures\Team;

abstract class TestCase extends Orchestra
{
    protected function setUp(): void
    {
        parent::setUp();

        // Real commits, because the package relies on row locks and after-commit events.
        Schema::dropAllTables();

        foreach ((array) glob(__DIR__.'/../database/migrations/*.php') as $migration) {
            (require $migration)->up();
        }

        Schema::create('teams', function (Blueprint $table) {
            $table->id();
            $table->string('name')->nullable();
        });

        Schema::create('jobs', function (Blueprint $table) {
            $table->id();
            $table->string('queue')->index();
            $table->longText('payload');
            $table->unsignedTinyInteger('attempts');
            $table->unsignedInteger('reserved_at')->nullable();
            $table->unsignedInteger('available_at');
            $table->unsignedInteger('created_at');
        });

        Schema::create('failed_jobs', function (Blueprint $table) {
            $table->id();
            $table->string('uuid')->unique();
            $table->text('connection');
            $table->text('queue');
            $table->longText('payload');
            $table->longText('exception');
            $table->timestamp('failed_at')->useCurrent();
        });
    }

    protected function getPackageProviders($app): array
    {
        return [CloudDomainsServiceProvider::class];
    }

    protected function defineEnvironment($app): void
    {
        $app['config']->set([
            'app.url' => 'https://app.example.net',
            'cache.default' => 'array',
            'queue.default' => 'database',
            'cloud-domains.token' => 'secret-api-token',
            'cloud-domains.environment' => 'env-1',
        ]);
    }

    protected function team(): Team
    {
        return Team::query()->create();
    }

    protected function work(): void
    {
        Artisan::call('queue:work', ['--stop-when-empty' => true, '--sleep' => 0]);

        $this->assertSame([], DB::table('failed_jobs')->pluck('exception')->all());
    }

    /**
     * When the queued wakes will run.
     *
     * @return list<string>
     */
    protected function wakes(): array
    {
        return DB::table('jobs')
            ->where('payload', 'like', '%WakeDomains%')
            ->orderBy('available_at')
            ->pluck('available_at')
            ->map(fn ($time) => Carbon::createFromTimestamp($time)->toTimeString())
            ->all();
    }

    /**
     * @param  array<string, mixed>  $options
     */
    protected static function domainOptions(array $options): DomainOptions
    {
        return new DomainOptions(
            zeroDowntime: $options['zero_downtime'] ?? false,
            cloudflare: Cloudflare::from($options['cloudflare'] ?? 'none'),
            wwwRedirect: isset($options['www_redirect']) ? WwwRedirect::from($options['www_redirect']) : null,
            wildcard: $options['wildcard'] ?? false,
        );
    }

    /**
     * @return array<string, mixed>
     */
    protected static function fixture(string $path): array
    {
        return json_decode((string) file_get_contents(__DIR__.'/../../shared/fixtures/'.$path), true, flags: JSON_THROW_ON_ERROR);
    }
}
