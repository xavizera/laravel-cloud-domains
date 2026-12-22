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
        Schema::connection($this->getConnection())->create('cloud_domains', function (Blueprint $table) {
            $table->uuid('id')->primary();

            // Use uuidMorphs or ulidMorphs if the models that own domains have UUID or ULID keys.
            $table->morphs('owner');

            $table->string('hostname', 253);
            $table->string('proven_hostname', 253)->nullable()->unique();
            $table->string('token');
            $table->string('state');
            $table->string('reason')->nullable();
            $table->string('operator_error')->nullable();
            $table->string('environment_id');
            $table->string('cloud_id')->nullable();
            $table->unsignedInteger('attempt')->default(1);
            $table->timestamp('create_sent_at')->nullable();
            $table->timestamp('create_refused_at')->nullable();
            $table->string('hostname_status')->nullable();
            $table->string('ssl_status')->nullable();
            $table->string('origin_status')->nullable();
            $table->json('dns_records')->nullable();
            $table->timestamp('verified_at')->nullable();
            $table->timestamp('activated_at')->nullable();
            $table->timestamp('checked_at')->nullable();
            $table->timestamp('next_check_at')->nullable()->index();
            $table->timestamp('expires_at')->nullable();
            $table->timestamps();

            $table->unique(['owner_type', 'owner_id', 'hostname']);
        });
    }

    public function down(): void
    {
        Schema::connection($this->getConnection())->dropIfExists('cloud_domains');
    }
};
