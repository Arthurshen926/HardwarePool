package dev.capyio.android;

public final class DisplayAvailabilityContractTest {
    public static void main(String[] args) {
        String peer = "bd9a5512-c721-49a8-ab25-e7ca1902f988";
        assert AndroidDisplayUseModule.valid(peer,0,0,0);
        assert AndroidDisplayUseModule.valid(peer,1600,2560,120000);
        assert !AndroidDisplayUseModule.valid(peer,0,1080,60000);
        assert !AndroidDisplayUseModule.valid(peer,1920,1080,144000);
        assert !AndroidDisplayUseModule.valid("00000000-0000-0000-0000-000000000000",0,0,0);
    }
}
