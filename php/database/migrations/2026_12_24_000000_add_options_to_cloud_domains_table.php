<?php

use Illuminate\Database\Migrations\Migration;
use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\Schema;

return new class extends Migration
{
    public function getConnection(): ?string
    {
        return config('cloud-domains.database');
    }

    public function up(): void
    {
        $schema = Schema::connection($this->getConnection());

        $schema->table('cloud_domains', function (Blueprint $table) {
            $table->boolean('zero_downtime')->default(false);
            $table->string('cloudflare')->default('none');
            $table->string('www_redirect')->nullable();
            $table->boolean('wildcard')->default(false);
        });

        $schema->create('cloud_domain_locks', function (Blueprint $table) {
            $table->string('name', 253)->primary();
        });
    }

    public function down(): void
    {
        $schema = Schema::connection($this->getConnection());

        $schema->dropIfExists('cloud_domain_locks');

        $schema->table('cloud_domains', function (Blueprint $table) {
            $table->dropColumn(['zero_downtime', 'cloudflare', 'www_redirect', 'wildcard']);
        });
    }
};
