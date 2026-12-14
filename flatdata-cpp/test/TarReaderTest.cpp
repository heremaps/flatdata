/**
 * Copyright (c) 2021 HERE Europe B.V.
 * See the LICENSE file in the root of this project for license details.
 */

#include <flatdata/flatdata.h>
#include <boost/filesystem.hpp>
#include "catch_amalgamated.hpp"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <string>

using namespace flatdata;

namespace
{
constexpr size_t BLOCK_SIZE = 512;

// Offsets of the header fields used by the tests (POSIX 1003.1-1990 / GNU tar)
constexpr size_t NAME_OFFSET = 0;
constexpr size_t SIZE_OFFSET = 124;
constexpr size_t SIZE_LENGTH = 12;
constexpr size_t CHKSUM_OFFSET = 148;
constexpr size_t CHKSUM_LENGTH = 8;
constexpr size_t TYPEFLAG_OFFSET = 156;
constexpr size_t MAGIC_OFFSET = 257;

enum class SizeEncoding
{
    octal,
    base256
};

void
encode_size( std::string& header, uint64_t size, SizeEncoding encoding )
{
    char* field = &header[ SIZE_OFFSET ];
    if ( encoding == SizeEncoding::octal )
    {
        std::snprintf( field, SIZE_LENGTH, "%011llo", static_cast< unsigned long long >( size ) );
        return;
    }

    // GNU base-256: highest bit of the first byte set, big-endian value in the remaining bytes
    field[ 0 ] = static_cast< char >( 0x80 );
    for ( size_t idx = SIZE_LENGTH - 1; idx > 0; --idx )
    {
        field[ idx ] = static_cast< char >( size & 0xFF );
        size >>= 8;
    }
}

std::string
make_header( const std::string& name,
             uint64_t size,
             char typeflag,
             SizeEncoding encoding = SizeEncoding::octal )
{
    std::string header( BLOCK_SIZE, '\0' );
    std::memcpy( &header[ NAME_OFFSET ], name.data( ), std::min< size_t >( name.size( ), 100 ) );
    std::memcpy( &header[ 100 ], "0000644", 7 );  // mode
    encode_size( header, size, encoding );
    header[ TYPEFLAG_OFFSET ] = typeflag;
    std::memcpy( &header[ MAGIC_OFFSET ], "ustar  ", 8 );  // GNU magic + version

    // Checksum is computed with the checksum field filled with spaces
    std::memset( &header[ CHKSUM_OFFSET ], ' ', CHKSUM_LENGTH );
    uint32_t sum = 0;
    for ( unsigned char c : header )
    {
        sum += c;
    }
    std::snprintf( &header[ CHKSUM_OFFSET ], 7, "%06o", sum );
    return header;
}

std::string
pad_to_block( std::string data )
{
    data.resize( ( data.size( ) + BLOCK_SIZE - 1 ) / BLOCK_SIZE * BLOCK_SIZE, '\0' );
    return data;
}

std::string
end_of_archive( )
{
    return std::string( 2 * BLOCK_SIZE, '\0' );
}

const std::string SCHEMA_NAME = "empty.schema";
const std::string SCHEMA_CONTENT = "namespace n{\narchive A {\n}\n}";
const std::string LONG_NAME
    = "Lorem-ipsum-dolor-sit-amet-consectetur-adipiscing-elit-sed-do-"
      "eiusmod-tempor-incididunt-ut-labore-et-dolore-magna-aliqua";
const std::string LONG_NAME_CONTENT = "hello";

// Valid archive with:
// * a regular file with an octal encoded size
// * a file with a long (>100 characters) name and a base-256 encoded size
std::string
create_test_tar_content( )
{
    return make_header( SCHEMA_NAME, SCHEMA_CONTENT.size( ), '0' )      // offset 0
           + pad_to_block( SCHEMA_CONTENT )                              // offset 512
           + make_header( "././@LongLink", LONG_NAME.size( ) + 1, 'L' )  // offset 1024
           + pad_to_block( LONG_NAME )                                   // offset 1536
           + make_header( LONG_NAME.substr( 0, 100 ),
                          LONG_NAME_CONTENT.size( ),
                          '0',
                          SizeEncoding::base256 )  // offset 2048
           + pad_to_block( LONG_NAME_CONTENT )     // offset 2560
           + end_of_archive( );
}

boost::filesystem::path
create_test_tar_archive( const std::string& content )
{
    auto tmpfile = boost::filesystem::temp_directory_path( ) / boost::filesystem::unique_path( );

    std::ofstream out( tmpfile.c_str( ), std::ios_base::binary );
    out.write( content.data( ), content.size( ) );
    out.close( );

    return tmpfile;
}
}  // namespace

TEST_CASE( "Read TAR file entries", "[TarReader]" )
{
    const std::string content = create_test_tar_content( );
    MemoryDescriptor tar_file( content.data( ), content.size( ) );

    auto files = internal::read_tar_file_entries( tar_file );

    REQUIRE( files.size( ) == 2 );
    // Test regular filename and octal filesize encoding
    CHECK( files[ 0 ].name == SCHEMA_NAME );
    CHECK( files[ 0 ].offset == 512 );
    CHECK( files[ 0 ].size == SCHEMA_CONTENT.size( ) );
    // Test long (>100 characters) filenames and base-256 filesize encoding
    CHECK( files[ 1 ].name == LONG_NAME );
    CHECK( files[ 1 ].offset == 2560 );
    CHECK( files[ 1 ].size == LONG_NAME_CONTENT.size( ) );
    CHECK( content.compare( files[ 1 ].offset, files[ 1 ].size, LONG_NAME_CONTENT ) == 0 );
}

TEST_CASE( "Read TAR file entries with large file sizes", "[TarReader]" )
{
    const uint64_t large_size = 20ull * 1024 * 1024 * 1024;
    const std::string header = make_header( "large.bin", large_size, '0', SizeEncoding::base256 );

    // Pretend the archive contains the 20 GiB of file data after the header. The reader only
    // dereferences headers, and there is none after this one, so only the 512 bytes backing
    // `header` are ever read.
    MemoryDescriptor tar_file( header.data( ), BLOCK_SIZE + large_size );

    auto files = internal::read_tar_file_entries( tar_file );

    REQUIRE( files.size( ) == 1 );
    CHECK( files[ 0 ].name == "large.bin" );
    CHECK( files[ 0 ].offset == 512 );
    CHECK( files[ 0 ].size == large_size );
}

TEST_CASE( "Reject TAR file entries exceeding the archive", "[TarReader]" )
{
    SECTION( "Size slightly larger than the remaining data" )
    {
        const std::string content
            = make_header( "file", 2 * BLOCK_SIZE + 1, '0' ) + std::string( 2 * BLOCK_SIZE, 'x' );
        MemoryDescriptor tar_file( content.data( ), content.size( ) );
        REQUIRE_THROWS_WITH( internal::read_tar_file_entries( tar_file ),
                             "Unexpected end of TAR file" );
    }

    SECTION( "Huge base-256 size in a truncated archive" )
    {
        const std::string content
            = make_header( "file", 20ull * 1024 * 1024 * 1024, '0', SizeEncoding::base256 );
        MemoryDescriptor tar_file( content.data( ), content.size( ) );
        REQUIRE_THROWS_WITH( internal::read_tar_file_entries( tar_file ),
                             "Unexpected end of TAR file" );
    }

    SECTION( "Long name exceeding the archive" )
    {
        const std::string content
            = make_header( "././@LongLink", 4 * BLOCK_SIZE, 'L' ) + pad_to_block( LONG_NAME );
        MemoryDescriptor tar_file( content.data( ), content.size( ) );
        REQUIRE_THROWS_WITH( internal::read_tar_file_entries( tar_file ),
                             "Unexpected end of TAR file" );
    }
}

TEST_CASE( "Accept TAR file entry ending exactly at the end of the archive", "[TarReader]" )
{
    const std::string content
        = make_header( "file", 2 * BLOCK_SIZE, '0' ) + std::string( 2 * BLOCK_SIZE, 'x' );
    MemoryDescriptor tar_file( content.data( ), content.size( ) );

    auto files = internal::read_tar_file_entries( tar_file );

    REQUIRE( files.size( ) == 1 );
    CHECK( files[ 0 ].offset == 512 );
    CHECK( files[ 0 ].size == 2 * BLOCK_SIZE );
}

TEST_CASE( "Read file from TAR file resource storage", "[TarReader]" )
{
    auto tmpfile = create_test_tar_archive( create_test_tar_content( ) );

    auto storage = TarArchiveResourceStorage::create( tmpfile.c_str( ) );
    REQUIRE( storage != nullptr );

    const std::string schema = std::string( storage->read_schema( "empty" ).char_ptr( ) );
    CHECK( schema == SCHEMA_CONTENT );

    boost::filesystem::remove_all( tmpfile );
}

TEST_CASE( "Fail to open truncated TAR file resource storage", "[TarReader]" )
{
    auto tmpfile = create_test_tar_archive(
        make_header( "file", 20ull * 1024 * 1024 * 1024, '0', SizeEncoding::base256 ) );

    auto storage = TarArchiveResourceStorage::create( tmpfile.c_str( ) );
    CHECK( storage == nullptr );

    boost::filesystem::remove_all( tmpfile );
}
